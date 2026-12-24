// Ambar for Unity. MIT licence, see LICENSE.md.
//
// Ambar operations started from the editor. Everything runs `ambar` on a worker thread and reports on the
// main thread, except Checkout.Blocking: Unity asks "may I edit this file?" synchronously, so the checkout
// that answers it has to finish before we return (short timeout, cancellable progress bar).

using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using UnityEditor;
using UnityEditor.SceneManagement;
using UnityEngine;
using UnityEngine.SceneManagement;

namespace Ambar.Unity
{
    public static class AmbarOps
    {
        public static bool Busy { get; private set; }
        public static string BusyLabel { get; private set; } = "";
        /// <summary>Last message worth showing in the window (result or error).</summary>
        public static string LastMessage { get; private set; } = "";
        public static MessageType LastMessageType { get; private set; } = MessageType.None;

        public static event Action Finished;

        static bool s_RefreshDisallowed;

        static void DisallowAutoRefresh()
        {
            if (s_RefreshDisallowed) return;
            AssetDatabase.DisallowAutoRefresh();
            s_RefreshDisallowed = true;
            AssemblyReloadEvents.beforeAssemblyReload += AllowAutoRefresh;
        }

        /// <summary>Also runs before a domain reload, so a reload in the middle of a sync cannot leave auto refresh off.</summary>
        static void AllowAutoRefresh()
        {
            if (!s_RefreshDisallowed) return;
            s_RefreshDisallowed = false;
            AssemblyReloadEvents.beforeAssemblyReload -= AllowAutoRefresh;
            AssetDatabase.AllowAutoRefresh();
        }

        static bool Interactive => !Application.isBatchMode;

        static void SetMessage(string text, MessageType type)
        {
            LastMessage = text ?? "";
            LastMessageType = type;
        }

        public static void ClearMessage() => SetMessage("", MessageType.None);

        /// <summary>Absolute paths for workspace paths, as the CLI wants them (unambiguous whatever -C is).</summary>
        static List<string> Abs(IEnumerable<string> wsPaths) =>
            wsPaths.Where(p => !string.IsNullOrEmpty(p)).Select(p => AmbarState.Map.ToAbsolute(p)).Distinct().ToList();

        /// <summary>Adds the .meta of each asset and the asset of each .meta when that partner is in <paramref name="candidates"/>.</summary>
        public static List<string> WithMetaPartners(IEnumerable<string> wsPaths, Func<string, bool> candidates)
        {
            var set = new List<string>();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var p in wsPaths)
            {
                if (seen.Add(p)) set.Add(p);
                var partner = PathMap.MetaPartner(p);
                if (candidates(partner) && seen.Add(partner)) set.Add(partner);
            }
            return set;
        }

        // ── generic async runner ──

        static void RunAsync(string label, List<string> args, List<string> stdinAbsPaths, int timeoutMs, Action<AmbarResult> done,
            bool refreshAfter = true)
        {
            if (!AmbarState.Active)
            {
                SetMessage("This project is not inside an Ambar workspace (or Ambar is turned off in Preferences).", MessageType.Warning);
                Finished?.Invoke();
                return;
            }
            if (Busy)
            {
                SetMessage($"Busy: {BusyLabel}. Try again when it has finished.", MessageType.Info);
                Finished?.Invoke();
                return;
            }
            var exe = AmbarSettings.Executable;
            var dir = AmbarState.ProjectDir;
            Busy = true;
            BusyLabel = label;
            int progressId = Progress.Start("Ambar", label, Progress.Options.Indefinite);
            AmbarState.Background(() => AmbarCli.Run(exe, dir, args, stdinAbsPaths, timeoutMs), r =>
            {
                Busy = false;
                BusyLabel = "";
                Progress.Finish(progressId, r.Ok ? Progress.Status.Succeeded : Progress.Status.Failed);
                try
                {
                    done(r);
                }
                finally
                {
                    AmbarState.ForgetReadOnly();
                    if (refreshAfter) AmbarState.RequestRefresh();
                    Finished?.Invoke();
                }
            });
        }

        static void ReportError(string what, AmbarResult r, bool dialog)
        {
            var text = $"{what} failed: {r.Error.Describe()}";
            SetMessage(text, MessageType.Error);
            Debug.LogWarning("[Ambar] " + text);
            if (dialog && Interactive) EditorUtility.DisplayDialog("Ambar", text, "OK");
        }

        // ── submit ──

        /// <summary>Saves open scenes and assets, pairs assets with their .meta, then submits.</summary>
        public static void Submit(IList<string> selectedWsPaths, string message, Action<bool> done = null)
        {
            if (string.IsNullOrWhiteSpace(message))
            {
                SetMessage("Write a message that says what changed.", MessageType.Warning);
                done?.Invoke(false);
                return;
            }
            if (selectedWsPaths.Count == 0)
            {
                SetMessage("Select at least one change to submit.", MessageType.Warning);
                done?.Invoke(false);
                return;
            }
            if (!SaveEverything())
            {
                SetMessage("Submit cancelled: the open scenes were not saved.", MessageType.Warning);
                done?.Invoke(false);
                return;
            }

            var changed = new HashSet<string>(
                (AmbarState.Status?.Changes ?? new List<AmbarFile>()).Select(f => f.Path), StringComparer.OrdinalIgnoreCase);
            var paths = WithMetaPartners(selectedWsPaths, changed.Contains);

            var blocked = paths.Select(AmbarState.Entry).Where(e => e != null && e.LockedByOther).ToList();
            if (blocked.Count > 0 && Interactive)
            {
                var list = string.Join("\n", blocked.Take(8).Select(e => $"• {e.WsPath}: locked by {Describe.Holder(e.Lock)}"));
                if (!EditorUtility.DisplayDialog("Ambar",
                        "These files are locked by someone else, so the server will refuse the submit:\n\n" + list +
                        "\n\nSubmit anyway?", "Submit", "Cancel"))
                {
                    done?.Invoke(false);
                    return;
                }
            }

            var args = new List<string> { "submit", "-m", message.Trim() };
            RunAsync($"Submitting {paths.Count} file(s)", args, Abs(paths), 0, r =>
            {
                if (r.Ok)
                {
                    var rep = SubmitReport.From(r.Data);
                    SetMessage($"Submitted change {rep.Change}: {rep.Files} file(s), {Describe.Bytes(rep.UploadedBytes)} uploaded.", MessageType.Info);
                    done?.Invoke(true);
                }
                else
                {
                    ReportError("Submit", r, true);
                    done?.Invoke(false);
                }
            });
        }

        /// <summary>Saves modified scenes that have a path, and all assets. False when the user cancelled.</summary>
        public static bool SaveEverything()
        {
            for (int i = 0; i < SceneManager.sceneCount; i++)
            {
                var s = SceneManager.GetSceneAt(i);
                if (!s.isLoaded || !s.isDirty) continue;
                if (string.IsNullOrEmpty(s.path))
                {
                    if (!EditorSceneManager.SaveCurrentModifiedScenesIfUserWantsTo()) return false;
                    break;
                }
                if (!EditorSceneManager.SaveScene(s)) return false;
            }
            AssetDatabase.SaveAssets();
            return true;
        }

        // ── get latest ──

        public static void Sync()
        {
            if (Busy)
            {
                SetMessage($"Busy: {BusyLabel}.", MessageType.Info);
                return;
            }
            if (Interactive && !EditorSceneManager.SaveCurrentModifiedScenesIfUserWantsTo())
            {
                SetMessage("Get latest cancelled.", MessageType.Info);
                return;
            }
            AssetDatabase.SaveAssets();
            var before = SceneSnapshot.Take();
            // Files change underneath Unity while the sync runs; import once, at the end.
            if (AmbarState.Active) DisallowAutoRefresh();
            RunAsync("Getting latest", new List<string> { "sync" }, null, 0, r =>
            {
                AllowAutoRefresh();
                AssetDatabase.Refresh(ImportAssetOptions.Default);
                before.ReloadChanged();
                if (!r.Ok)
                {
                    ReportError("Get latest", r, true);
                    return;
                }
                var rep = SyncReport.From(r.Data);
                var text = $"Up to date at change {rep.SyncedTo}: {rep.Updated} updated, {rep.Deleted} deleted" +
                           (rep.DownloadedBytes > 0 ? $", {Describe.Bytes(rep.DownloadedBytes)} downloaded" : "") + ".";
                var type = MessageType.Info;
                if (rep.Merged.Count > 0) text += $"\nMerged automatically: {string.Join(", ", rep.Merged.Take(5))}{(rep.Merged.Count > 5 ? "…" : "")}";
                if (rep.Conflicts.Count > 0)
                {
                    text += $"\n{rep.Conflicts.Count} conflict(s): resolve them below.";
                    type = MessageType.Warning;
                }
                if (rep.Skipped.Count > 0)
                {
                    text += $"\n{rep.Skipped.Count} file(s) skipped (in use?): " +
                            string.Join("; ", rep.Skipped.Take(5).Select(p => p.ToString())) + ". Get latest again to retry.";
                    type = MessageType.Warning;
                }
                SetMessage(text, type);
            });
            // RunAsync refuses when inactive or busy; give the refresh back in that case.
            if (!Busy) AllowAutoRefresh();
        }

        // ── revert, resolve, checkout, release ──

        public static void Revert(IList<string> wsPaths, bool ask = true)
        {
            if (wsPaths.Count == 0) return;
            var changed = new HashSet<string>(
                (AmbarState.Status?.Changes ?? new List<AmbarFile>()).Select(f => f.Path), StringComparer.OrdinalIgnoreCase);
            var paths = WithMetaPartners(wsPaths, changed.Contains);
            if (ask && Interactive)
            {
                var list = string.Join("\n", paths.Take(10).Select(p => "• " + p)) + (paths.Count > 10 ? $"\n… and {paths.Count - 10} more" : "");
                if (!EditorUtility.DisplayDialog("Ambar: revert",
                        "Throw away your changes to these files and release their locks?\n\n" + list +
                        "\n\nYour version is kept in .ambar/trash, so `ambar restore` can bring it back.", "Revert", "Cancel"))
                    return;
            }
            AssetDatabase.SaveAssets();
            var before = SceneSnapshot.Take();
            RunAsync($"Reverting {paths.Count} file(s)", new List<string> { "revert" }, Abs(paths), 0, r =>
            {
                AssetDatabase.Refresh();
                before.ReloadChanged();
                if (!r.Ok)
                {
                    ReportError("Revert", r, true);
                    return;
                }
                var rep = RevertReport.From(r.Data);
                var text = $"Reverted {rep.Done.Count} file(s).";
                if (rep.Skipped.Count > 0) text += " Skipped: " + string.Join("; ", rep.Skipped.Take(5).Select(p => p.ToString()));
                SetMessage(text, rep.Skipped.Count > 0 ? MessageType.Warning : MessageType.Info);
            });
        }

        /// <summary><paramref name="how"/>: mine, theirs or merged.</summary>
        public static void Resolve(IList<string> wsPaths, string how)
        {
            if (wsPaths.Count == 0) return;
            if (how == "theirs" && Interactive && !EditorUtility.DisplayDialog("Ambar: take theirs",
                    $"Replace your version of {wsPaths.Count} file(s) with the server's? Yours goes to .ambar/trash.", "Take theirs", "Cancel"))
                return;
            var before = SceneSnapshot.Take();
            RunAsync($"Resolving {wsPaths.Count} conflict(s)", new List<string> { "resolve", "--" + how }, Abs(wsPaths), 0, r =>
            {
                AssetDatabase.Refresh();
                before.ReloadChanged();
                if (!r.Ok)
                {
                    ReportError("Resolve", r, true);
                    return;
                }
                var rep = RevertReport.From(r.Data);
                SetMessage($"Resolved {rep.Done.Count} file(s) using {how}." +
                           (rep.Skipped.Count > 0 ? " Skipped: " + string.Join("; ", rep.Skipped.Take(5)) : ""),
                    rep.Skipped.Count > 0 ? MessageType.Warning : MessageType.Info);
            });
        }

        /// <summary>Explicit checkout from a menu or button; asynchronous.</summary>
        public static void CheckoutAsync(IList<string> wsPaths)
        {
            if (wsPaths.Count == 0) return;
            var paths = WithMetaPartners(wsPaths, p => File.Exists(AmbarState.Map.ToAbsolute(p)) && AmbarState.IsReadOnly(AmbarState.Map.ToAbsolute(p)));
            RunAsync($"Checking out {paths.Count} file(s)", new List<string> { "edit" }, Abs(paths), 0, r =>
            {
                if (!r.Ok)
                {
                    if (r.ErrorCode == "offline" && Checkout.AskOffline(paths)) return;
                    ReportError("Check out", r, true);
                    return;
                }
                var rep = EditReport.From(r.Data);
                ReportEdit("Checked out", rep, true);
            });
        }

        public static void Release(IList<string> wsPaths)
        {
            if (wsPaths.Count == 0) return;
            RunAsync($"Releasing {wsPaths.Count} lock(s)", new List<string> { "unlock" }, Abs(wsPaths), 0, r =>
            {
                if (!r.Ok)
                {
                    ReportError("Release", r, true);
                    return;
                }
                ReportEdit("Released", EditReport.From(r.Data), true);
            });
        }

        internal static void ReportEdit(string verb, EditReport rep, bool dialog)
        {
            var text = $"{verb} {rep.Done.Count} file(s).";
            if (rep.Synced.Count > 0) text += $" Updated to the latest revision first: {rep.Synced.Count}.";
            if (rep.Denied.Count > 0)
            {
                text += "\nRefused:\n" + string.Join("\n", rep.Denied.Take(8).Select(d => "• " + Checkout.Explain(d)));
                if (dialog && Interactive) EditorUtility.DisplayDialog("Ambar", text, "OK");
            }
            SetMessage(text, rep.Denied.Count > 0 ? MessageType.Warning : MessageType.Info);
        }

        // ── history, ui ──

        public static void History(string wsPath, Action<List<ChangeInfo>, AmbarError> done)
        {
            var args = new List<string> { "history" };
            if (!string.IsNullOrEmpty(wsPath)) args.Add(AmbarState.Map.ToAbsolute(wsPath));
            args.Add("--limit");
            args.Add("100");
            RunAsync("Reading history", args, null, 60000, r =>
            {
                if (r.Ok) done(ChangeInfo.ListFrom(r.Data), null);
                else done(null, r.Error);
            }, refreshAfter: false);
        }

        public static void Show(long change, Action<JNode, AmbarError> done)
        {
            RunAsync($"Reading change {change}", new List<string> { "show", change.ToString() }, null, 60000, r =>
            {
                if (r.Ok) done(r.Data, null);
                else done(null, r.Error);
            }, refreshAfter: false);
        }

        public static void OpenAmbarApp()
        {
            var exe = AmbarSettings.Executable;
            if (!AmbarCli.Launch(exe, AmbarState.ProjectDir, new List<string> { "ui" }, out var error))
            {
                SetMessage(error, MessageType.Error);
                if (Interactive) EditorUtility.DisplayDialog("Ambar", error, "OK");
            }
            else SetMessage("Opening Ambar in your browser…", MessageType.Info);
        }
    }

    /// <summary>The synchronous checkout behind Unity's "may I edit this?" questions.</summary>
    public static class Checkout
    {
        /// <summary>
        /// Checks out the given workspace paths and waits (short timeout, cancellable progress bar). Returns
        /// the workspace paths that are still not writable afterwards; shows why when <paramref name="explain"/>.
        /// </summary>
        public static List<string> Blocking(IList<string> wsPaths, string why, bool explain = true)
        {
            var notDone = new List<string>();
            if (wsPaths.Count == 0 || !AmbarState.Active) return notDone;
            var map = AmbarState.Map;
            var exe = AmbarSettings.Executable;
            var abs = wsPaths.Select(map.ToAbsolute).Distinct().ToList();
            var timeout = AmbarSettings.CheckoutTimeoutSeconds * 1000;
            var title = "Ambar: checking out";
            var info = wsPaths.Count == 1 ? wsPaths[0] : $"{wsPaths.Count} files";
            if (!string.IsNullOrEmpty(why)) info = $"{why}: {info}";
            var start = EditorApplication.timeSinceStartup;
            bool interactive = !Application.isBatchMode;

            AmbarResult r;
            try
            {
                r = AmbarCli.Run(exe, AmbarState.ProjectDir, new List<string> { "edit" }, abs, timeout, () =>
                {
                    if (!interactive) return false;
                    var elapsed = (float)(EditorApplication.timeSinceStartup - start);
                    return EditorUtility.DisplayCancelableProgressBar(title, info, Mathf.Clamp01(elapsed / (timeout / 1000f)));
                });
            }
            finally
            {
                if (interactive) EditorUtility.ClearProgressBar();
            }
            AmbarState.ForgetReadOnly();
            AmbarState.RequestRefresh();

            string problem = null;
            if (!r.Ok)
            {
                if (r.ErrorCode == "offline" && interactive && AskOfflineBlocking(abs))
                {
                    AmbarState.ForgetReadOnly();
                }
                else if (r.ErrorCode == AmbarCli.Timeout)
                {
                    problem = $"The checkout did not finish within {timeout / 1000} s, so Unity keeps the file read-only.\n" +
                              "The server may be slow or unreachable. Try again, or check the Ambar window.";
                }
                else if (r.ErrorCode != AmbarCli.Cancelled)
                {
                    problem = DescribeDenial(r.Error);
                }
            }
            else
            {
                var rep = EditReport.From(r.Data);
                if (rep.Denied.Count > 0)
                    problem = "Ambar refused to check out:\n" + string.Join("\n", rep.Denied.Take(8).Select(d => "• " + Explain(d)));
            }

            foreach (var ws in wsPaths)
            {
                var a = map.ToAbsolute(ws);
                if (File.Exists(a) && AmbarState.IsReadOnly(a)) notDone.Add(ws);
            }
            if (problem != null && notDone.Count > 0 && explain)
            {
                Debug.LogWarning("[Ambar] " + problem);
                if (interactive) EditorUtility.DisplayDialog("Ambar", problem, "OK");
            }
            return notDone;
        }

        static string DescribeDenial(AmbarError e)
        {
            if (e.Paths.Count > 0)
                return "Ambar refused to check out:\n" + string.Join("\n", e.Paths.Take(8).Select(d => "• " + Explain(d))) +
                       (string.IsNullOrEmpty(e.Hint) ? "" : "\n\n" + e.Hint);
            return e.Describe();
        }

        /// <summary>A denial with the lock holder from the cache when the server's message lacks it.</summary>
        public static string Explain(PathProblem d)
        {
            var s = d.ToString();
            if (d.Code == "locked")
            {
                var e = AmbarState.Entry(d.Path) ?? AmbarState.Entry(AmbarState.Map?.FromAbsolute(d.Path));
                if (e?.Lock != null && !e.Lock.Mine && !s.Contains(e.Lock.User)) s += $" (locked by {Describe.Holder(e.Lock)})";
            }
            else if (d.Code == "outdated")
            {
                s += " Get latest first, then check it out.";
            }
            return s;
        }

        static bool AskOfflineBlocking(List<string> absPaths)
        {
            if (!EditorUtility.DisplayDialog("Ambar: server unreachable",
                    "The Ambar server cannot be reached, so the file cannot be locked.\n\n" +
                    "Make it writable anyway? Someone else may change the same file meanwhile; Ambar will tell you when you submit.",
                    "Make writable", "Keep read-only"))
                return false;
            var r = AmbarCli.Run(AmbarSettings.Executable, AmbarState.ProjectDir, new List<string> { "edit", "--offline" }, absPaths, 15000);
            if (!r.Ok) Debug.LogWarning("[Ambar] Offline checkout failed: " + r.Error.Describe());
            return r.Ok;
        }

        /// <summary>Asynchronous variant for the explicit menu command.</summary>
        internal static bool AskOffline(List<string> wsPaths)
        {
            if (Application.isBatchMode) return false;
            bool ok = AskOfflineBlocking(wsPaths.Select(AmbarState.Map.ToAbsolute).ToList());
            AmbarState.ForgetReadOnly();
            AmbarState.RequestRefresh();
            return ok;
        }
    }

    /// <summary>Remembers the open scenes' files so they can be reloaded when an operation changed them.</summary>
    public sealed class SceneSnapshot
    {
        readonly Dictionary<string, DateTime> m_Times = new Dictionary<string, DateTime>(StringComparer.OrdinalIgnoreCase);

        public static SceneSnapshot Take()
        {
            var s = new SceneSnapshot();
            for (int i = 0; i < SceneManager.sceneCount; i++)
            {
                var scene = SceneManager.GetSceneAt(i);
                if (string.IsNullOrEmpty(scene.path)) continue;
                s.m_Times[scene.path] = Stamp(scene.path);
            }
            return s;
        }

        static DateTime Stamp(string assetPath)
        {
            try
            {
                return File.Exists(assetPath) ? File.GetLastWriteTimeUtc(assetPath) : DateTime.MinValue;
            }
            catch (Exception)
            {
                return DateTime.MinValue;
            }
        }

        /// <summary>Reloads every open scene whose file changed, unless an open scene has unsaved edits.</summary>
        public void ReloadChanged()
        {
            if (Application.isBatchMode) return;
            var changed = m_Times.Where(kv => Stamp(kv.Key) != kv.Value).Select(kv => kv.Key).ToList();
            if (changed.Count == 0) return;
            for (int i = 0; i < SceneManager.sceneCount; i++)
            {
                if (SceneManager.GetSceneAt(i).isDirty)
                {
                    Debug.LogWarning("[Ambar] These open scenes changed on disk, but a scene has unsaved edits, so nothing was reloaded: " +
                                     string.Join(", ", changed));
                    return;
                }
            }
            var setup = EditorSceneManager.GetSceneManagerSetup().Where(s => File.Exists(s.path)).ToArray();
            if (setup.Length > 0 && !setup.Any(s => s.isActive))
            {
                var first = setup.FirstOrDefault(s => s.isLoaded) ?? setup[0];
                first.isActive = true;
                first.isLoaded = true;
            }
            // Opening an empty scene first forces every scene of the setup to be read again from disk.
            EditorSceneManager.NewScene(NewSceneSetup.EmptyScene, NewSceneMode.Single);
            if (setup.Length > 0) EditorSceneManager.RestoreSceneManagerSetup(setup);
            Debug.Log("[Ambar] Reloaded changed scenes: " + string.Join(", ", changed));
        }
    }
}
