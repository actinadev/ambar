// Ambar for Unity. MIT licence, see LICENSE.md.
//
// Unity's AssetModificationProcessor hooks. A lockable file is read-only on disk until it is checked out
// (DESIGN §1.2), so "is it open for edit" is answered from the read-only bit plus the cached lock list,
// and "make it editable" is `ambar edit`. Unity finds these static methods by name; each name exists
// once so that its reflection lookup is never ambiguous.

using System.Collections.Generic;
using System.IO;
using System.Linq;
using UnityEditor;
using UnityEngine;

namespace Ambar.Unity
{
    public sealed class AmbarAssetProcessor : AssetModificationProcessor
    {
        // ── editability ──

        /// <summary>False for files someone else has locked: those cannot be opened for edit at all.</summary>
        static bool CanOpenForEdit(string[] assetOrMetaFilePaths, List<string> outNotEditablePaths, StatusQueryOptions statusQueryOptions)
        {
            if (!AmbarState.Active) return true;
            bool all = true;
            foreach (var p in assetOrMetaFilePaths)
            {
                if (!AmbarState.LockedByOther(p)) continue;
                outNotEditablePaths.Add(p);
                all = false;
            }
            return all;
        }

        /// <summary>False for read-only (not checked out) files and files someone else has locked.</summary>
        static bool IsOpenForEdit(string[] assetOrMetaFilePaths, List<string> outNotEditablePaths, StatusQueryOptions statusQueryOptions)
        {
            if (!AmbarState.Active) return true;
            bool all = true;
            foreach (var p in assetOrMetaFilePaths)
            {
                if (AmbarState.NotEditableReason(p) == null) continue;
                outNotEditablePaths.Add(p);
                all = false;
            }
            return all;
        }

        /// <summary>Unity's "Check out" (Inspector button, AssetDatabase.MakeEditable): `ambar edit`, waiting for the answer.</summary>
        static bool MakeEditable(string[] paths, string prompt, List<string> outNotEditablePaths)
        {
            if (!AmbarState.Active) return true;
            var notDone = EnsureWritable(paths, "Edit");
            foreach (var p in notDone) outNotEditablePaths.Add(p);
            return notDone.Count == 0;
        }

        /// <summary>Text/binary serialization switch rewrites the files: check them out first.</summary>
        static void FileModeChanged(string[] assets, UnityEditor.VersionControl.FileMode mode)
        {
            if (!AmbarState.Active) return;
            EnsureWritable(assets, "Change serialization mode");
        }

        // ── save, move, delete ──

        /// <summary>Checks out read-only files about to be saved; drops (and names) those that stay read-only.</summary>
        static string[] OnWillSaveAssets(string[] paths)
        {
            if (!AmbarState.Active || paths == null || paths.Length == 0) return paths;
            var notDone = new HashSet<string>(EnsureWritable(paths, "Save", explain: false));
            if (notDone.Count == 0) return paths;

            var kept = paths.Where(p => !notDone.Contains(p)).ToArray();
            var lines = notDone.Take(10).Select(p =>
            {
                var e = AmbarState.EntryForAsset(p);
                return e != null && e.LockedByOther ? $"• {p}: locked by {Describe.Holder(e.Lock)}" : $"• {p}: still read-only (not checked out)";
            });
            var text = "These files were NOT saved because they could not be checked out:\n\n" + string.Join("\n", lines) +
                       (notDone.Count > 10 ? $"\n… and {notDone.Count - 10} more" : "") +
                       "\n\nYour edits are still in the editor. Check the files out (Window > Ambar), or save them under another name.";
            Debug.LogWarning("[Ambar] " + text);
            if (!Application.isBatchMode) EditorUtility.DisplayDialog("Ambar: not saved", text, "OK");
            return kept;
        }

        static AssetMoveResult OnWillMoveAsset(string sourcePath, string destinationPath)
        {
            if (!AmbarState.Active) return AssetMoveResult.DidNotMove;
            return PrepareRemoval(sourcePath, "Move") ? AssetMoveResult.DidNotMove : AssetMoveResult.FailedMove;
        }

        static AssetDeleteResult OnWillDeleteAsset(string assetPath, RemoveAssetOptions options)
        {
            if (!AmbarState.Active) return AssetDeleteResult.DidNotDelete;
            return PrepareRemoval(assetPath, "Delete") ? AssetDeleteResult.DidNotDelete : AssetDeleteResult.FailedDelete;
        }

        // ── helpers ──

        /// <summary>
        /// Checks out the read-only files among <paramref name="assetPaths"/> (with their .meta when that is
        /// read-only too). Returns the given paths that are still not writable.
        /// </summary>
        internal static List<string> EnsureWritable(IEnumerable<string> assetPaths, string why, bool explain = true)
        {
            var notDone = new List<string>();
            var wsToAsset = new Dictionary<string, string>();
            var toCheckOut = new List<string>();
            foreach (var p in assetPaths)
            {
                var ws = AmbarState.WsPath(p);
                if (ws == null) continue;
                var abs = AmbarState.Map.ToAbsolute(ws);
                if (Directory.Exists(abs)) continue;
                bool needs = AmbarState.IsReadOnly(abs) || AmbarState.LockedByOther(p);
                if (!needs) continue;
                wsToAsset[ws] = p;
                toCheckOut.Add(ws);
                var meta = PathMap.MetaPartner(ws);
                if (!ws.EndsWith(".meta", System.StringComparison.OrdinalIgnoreCase) && AmbarState.IsReadOnly(AmbarState.Map.ToAbsolute(meta)))
                    toCheckOut.Add(meta);
            }
            if (toCheckOut.Count == 0) return notDone;
            var still = new HashSet<string>(Checkout.Blocking(toCheckOut.Distinct().ToList(), why, explain));
            foreach (var kv in wsToAsset)
            {
                if (still.Contains(kv.Key)) notDone.Add(kv.Value);
                else if (AmbarState.LockedByOther(kv.Value) && AmbarState.IsReadOnly(AmbarState.Map.ToAbsolute(kv.Key))) notDone.Add(kv.Value);
            }
            return notDone;
        }

        /// <summary>
        /// Before a move or delete: refuses when someone else holds a lock on the file (or inside the folder),
        /// otherwise checks out what is read-only so the server knows we are working on it. Unity then
        /// performs the move or delete itself.
        /// </summary>
        static bool PrepareRemoval(string assetPath, string verb)
        {
            var ws = AmbarState.WsPath(assetPath);
            if (ws == null) return true;
            var abs = AmbarState.Map.ToAbsolute(ws);
            var files = new List<string>();
            if (Directory.Exists(abs))
            {
                var prefix = PathMap.Key(ws) + "/";
                var locked = AmbarState.Entries.Where(e => e.LockedByOther && PathMap.Key(e.WsPath).StartsWith(prefix)).ToList();
                if (locked.Count > 0)
                    return Refuse(verb, assetPath, locked);
                try
                {
                    foreach (var f in Directory.EnumerateFiles(abs, "*", SearchOption.AllDirectories))
                        if ((File.GetAttributes(f) & FileAttributes.ReadOnly) != 0)
                        {
                            var w = AmbarState.Map.FromAbsolute(f);
                            if (w != null) files.Add(w);
                        }
                }
                catch (IOException)
                {
                    // Let Unity try; it reports its own errors.
                }
                catch (System.UnauthorizedAccessException)
                {
                }
                var folderMeta = ws + ".meta";
                if (AmbarState.IsReadOnly(AmbarState.Map.ToAbsolute(folderMeta))) files.Add(folderMeta);
            }
            else
            {
                var e = AmbarState.Entry(ws);
                if (e != null && e.LockedByOther) return Refuse(verb, assetPath, new List<AmbarEntry> { e });
                foreach (var w in new[] { ws, ws + ".meta" })
                    if (AmbarState.IsReadOnly(AmbarState.Map.ToAbsolute(w))) files.Add(w);
            }
            if (files.Count == 0) return true;
            var still = Checkout.Blocking(files, verb);
            return still.Count == 0;
        }

        static bool Refuse(string verb, string assetPath, List<AmbarEntry> locked)
        {
            var list = string.Join("\n", locked.Take(8).Select(e => $"• {e.WsPath}: locked by {Describe.Holder(e.Lock)}"));
            var text = $"{verb} of {assetPath} refused: someone else is working on it.\n\n{list}" +
                       (locked.Count > 8 ? $"\n… and {locked.Count - 8} more" : "") +
                       "\n\nAsk them to submit or release the lock first.";
            Debug.LogWarning("[Ambar] " + text);
            if (!Application.isBatchMode) EditorUtility.DisplayDialog("Ambar", text, "OK");
            return false;
        }
    }

    /// <summary>Asks for a refresh soon after Unity imported, moved or deleted something.</summary>
    sealed class AmbarPostprocessor : AssetPostprocessor
    {
        static void OnPostprocessAllAssets(string[] importedAssets, string[] deletedAssets, string[] movedAssets, string[] movedFromAssetPaths)
        {
            if (Application.isBatchMode) return;
            if (importedAssets.Length + deletedAssets.Length + movedAssets.Length == 0) return;
            AmbarState.ForgetReadOnly();
            AmbarState.RequestRefresh(2);
        }
    }
}
