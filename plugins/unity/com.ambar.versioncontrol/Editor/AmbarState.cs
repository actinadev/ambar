// Ambar for Unity. MIT licence, see LICENSE.md.
//
// The cached view of the workspace that every editor hook reads. It is refreshed by `ambar status` in the
// background (worker thread), at most every RefreshSeconds while the editor has focus, when it gets focus,
// and shortly after assets change or an Ambar operation finishes. Hooks that Unity calls on every repaint
// (IsOpenForEdit, the Project window overlay) only read this cache and the file's read-only bit.

using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.IO;
using System.Threading;
using UnityEditor;
using UnityEditorInternal;
using UnityEngine;

namespace Ambar.Unity
{
    [InitializeOnLoad]
    public static class AmbarState
    {
        // ── public state (main thread) ──
        public static PathMap Map { get; private set; }
        public static StatusReport Status { get; private set; }
        public static AmbarError LastError { get; private set; }
        public static DateTime LastRefreshUtc { get; private set; }
        public static bool Refreshing { get; private set; }

        /// <summary>Raised on the main thread after each refresh and after Reset.</summary>
        public static event Action Changed;

        /// <summary>False in batch mode, when disabled, and outside a workspace: every hook then lets Unity do what it would do anyway.</summary>
        public static bool Active => !s_Passive && AmbarSettings.Enabled && Map != null;

        public static string ProjectDir { get; private set; }

        static bool s_Passive;
        static Dictionary<string, AmbarEntry> s_Index = new Dictionary<string, AmbarEntry>();
        static readonly Dictionary<string, string> s_AssetToWs = new Dictionary<string, string>();
        static readonly Dictionary<string, (bool readOnly, double at)> s_ReadOnly = new Dictionary<string, (bool, double)>();
        static readonly ConcurrentQueue<Action> s_MainThread = new ConcurrentQueue<Action>();
        static int s_MainThreadId;

        static double s_NextRefresh;
        static double s_NextRootCheck;
        static bool s_WasActiveApp = true;
        static bool s_RefreshAgain;
        static int s_Generation;

        static AmbarState()
        {
            s_MainThreadId = Thread.CurrentThread.ManagedThreadId;
            ProjectDir = PathMap.Normalize(Path.GetDirectoryName(Application.dataPath));
            s_Passive = Application.isBatchMode;
            if (s_Passive) return;
            EditorApplication.update += Tick;
            FindRoot();
            s_NextRefresh = 0;
        }

        // ── main-thread queue for worker results ──

        /// <summary>Runs <paramref name="work"/> on a worker thread and <paramref name="done"/> on the main thread.</summary>
        public static void Background<T>(Func<T> work, Action<T> done)
        {
            ThreadPool.QueueUserWorkItem(_ =>
            {
                T r;
                try
                {
                    r = work();
                }
                catch (Exception e)
                {
                    s_MainThread.Enqueue(() => Debug.LogException(e));
                    return;
                }
                s_MainThread.Enqueue(() => done(r));
            });
        }

        public static void OnMainThread(Action a)
        {
            if (Thread.CurrentThread.ManagedThreadId == s_MainThreadId) a();
            else s_MainThread.Enqueue(a);
        }

        static void Pump()
        {
            int n = 0;
            while (n++ < 64 && s_MainThread.TryDequeue(out var a))
            {
                try
                {
                    a();
                }
                catch (Exception e)
                {
                    Debug.LogException(e);
                }
            }
        }

        // ── refresh scheduling ──

        static void Tick()
        {
            Pump();
            if (!AmbarSettings.Enabled) return;
            var now = EditorApplication.timeSinceStartup;
            bool activeApp = InternalEditorUtility.isApplicationActive;
            bool gainedFocus = activeApp && !s_WasActiveApp;
            s_WasActiveApp = activeApp;

            if (Map == null)
            {
                if (gainedFocus || now >= s_NextRootCheck)
                {
                    s_NextRootCheck = now + 30;
                    if (FindRoot()) s_NextRefresh = 0;
                }
                return;
            }
            if (Refreshing || AmbarOps.Busy) return;
            // s_NextRefresh == 0: explicitly requested, runs even without focus.
            if (gainedFocus || s_NextRefresh <= 0 || (activeApp && now >= s_NextRefresh)) Refresh();
        }

        /// <summary>Asks for a refresh after <paramref name="delaySeconds"/> (sooner requests win).</summary>
        public static void RequestRefresh(double delaySeconds = 0)
        {
            if (s_Passive) return;
            if (Refreshing)
            {
                s_RefreshAgain = true;
                return;
            }
            var at = delaySeconds <= 0 ? 0 : EditorApplication.timeSinceStartup + delaySeconds;
            if (at < s_NextRefresh) s_NextRefresh = at;
        }

        /// <summary>Forgets everything (settings changed); finds the workspace again.</summary>
        public static void Reset()
        {
            s_Generation++;
            Status = null;
            LastError = null;
            s_Index = new Dictionary<string, AmbarEntry>();
            s_AssetToWs.Clear();
            s_ReadOnly.Clear();
            Map = null;
            Refreshing = false;
            s_RefreshAgain = false;
            if (!s_Passive && AmbarSettings.Enabled) FindRoot();
            s_NextRefresh = 0;
            Changed?.Invoke();
            EditorApplication.RepaintProjectWindow();
        }

        static bool FindRoot()
        {
            var root = PathMap.FindWorkspaceRoot(ProjectDir);
            if (root == null)
            {
                Map = null;
                return false;
            }
            if (Map == null || !string.Equals(Map.Root, root, StringComparison.OrdinalIgnoreCase))
            {
                Map = new PathMap(root, ProjectDir);
                s_AssetToWs.Clear();
            }
            return true;
        }

        public static void Refresh()
        {
            if (s_Passive || Refreshing || Map == null) return;
            var exe = AmbarSettings.Executable;
            s_NextRefresh = EditorApplication.timeSinceStartup + AmbarSettings.RefreshSeconds;
            if (exe == null)
            {
                SetError(AmbarError.Local(AmbarCli.NotInstalled, "The ambar program was not found.",
                    "Install Ambar, or set its location in Preferences > Ambar."));
                s_NextRefresh = EditorApplication.timeSinceStartup + 60;
                return;
            }
            Refreshing = true;
            int gen = s_Generation;
            var dir = ProjectDir;
            Background(() => AmbarCli.Run(exe, dir, new List<string> { "status" }, null, 120000), r =>
            {
                if (gen != s_Generation) return;
                Refreshing = false;
                LastRefreshUtc = DateTime.UtcNow;
                s_NextRefresh = s_RefreshAgain ? 0 : EditorApplication.timeSinceStartup + AmbarSettings.RefreshSeconds;
                s_RefreshAgain = false;
                if (r.Ok)
                {
                    Apply(StatusReport.From(r.Data));
                    LastError = null;
                }
                else
                {
                    if (r.ErrorCode == "not_a_workspace")
                    {
                        Map = null;
                        Status = null;
                        s_Index = new Dictionary<string, AmbarEntry>();
                    }
                    SetError(r.Error);
                }
                s_ReadOnly.Clear();
                Changed?.Invoke();
                EditorApplication.RepaintProjectWindow();
            });
        }

        static void SetError(AmbarError e)
        {
            LastError = e;
            Changed?.Invoke();
        }

        /// <summary>Replaces the cache with a status report (also used by tests).</summary>
        public static void Apply(StatusReport s)
        {
            Status = s;
            if (!string.IsNullOrEmpty(s.Workspace.Root))
            {
                var root = PathMap.Normalize(s.Workspace.Root);
                if (Map == null || !string.Equals(Map.Root, root, StringComparison.OrdinalIgnoreCase))
                {
                    Map = new PathMap(root, ProjectDir);
                    s_AssetToWs.Clear();
                }
            }
            s_Index = StatusIndex.Build(s);
        }

        // ── queries used by the hooks ──

        /// <summary>Workspace path of a Unity asset path ("Assets/…", "Packages/…"), or null when outside the workspace.</summary>
        public static string WsPath(string assetPath)
        {
            if (Map == null || string.IsNullOrEmpty(assetPath)) return null;
            if (s_AssetToWs.TryGetValue(assetPath, out var ws)) return ws;
            string physical;
            try
            {
                physical = FileUtil.GetPhysicalPath(assetPath);
                if (string.IsNullOrEmpty(physical)) physical = assetPath;
                physical = Path.GetFullPath(Path.IsPathRooted(physical) ? physical : Path.Combine(ProjectDir, physical));
            }
            catch (Exception)
            {
                return null;
            }
            ws = Map.FromAbsolute(physical);
            if (s_AssetToWs.Count > 50000) s_AssetToWs.Clear();
            s_AssetToWs[assetPath] = ws;
            return ws;
        }

        public static string AbsolutePath(string assetPath)
        {
            var ws = WsPath(assetPath);
            return ws == null ? null : Map.ToAbsolute(ws);
        }

        /// <summary>Unity path for a workspace path ("Assets/…"), or null when outside the project.</summary>
        public static string AssetPath(string wsPath) => Map?.ToProjectRelative(wsPath);

        public static AmbarEntry Entry(string wsPath)
        {
            if (wsPath == null) return null;
            return s_Index.TryGetValue(PathMap.Key(wsPath), out var e) ? e : null;
        }

        public static AmbarEntry EntryForAsset(string assetPath) => Entry(WsPath(assetPath));

        /// <summary>Read-only bit on disk, cached for 2 s. False when the file does not exist.</summary>
        public static bool IsReadOnly(string absolutePath)
        {
            var now = EditorApplication.timeSinceStartup;
            if (s_ReadOnly.TryGetValue(absolutePath, out var c) && now - c.at < 2) return c.readOnly;
            bool ro = false;
            try
            {
                if (System.IO.File.Exists(absolutePath))
                    ro = (System.IO.File.GetAttributes(absolutePath) & FileAttributes.ReadOnly) != 0;
            }
            catch (Exception)
            {
                ro = false;
            }
            if (s_ReadOnly.Count > 20000) s_ReadOnly.Clear();
            s_ReadOnly[absolutePath] = (ro, now);
            return ro;
        }

        public static void ForgetReadOnly() => s_ReadOnly.Clear();

        /// <summary>Why the asset is not editable, or null when it is. Reads only the cache and the disk.</summary>
        public static string NotEditableReason(string assetPath)
        {
            if (!Active) return null;
            var ws = WsPath(assetPath);
            if (ws == null) return null;
            return StatusIndex.NotEditableReason(ws, Entry(ws), IsReadOnly(Map.ToAbsolute(ws)));
        }

        public static bool LockedByOther(string assetPath)
        {
            if (!Active) return false;
            var e = EntryForAsset(assetPath);
            return e != null && e.LockedByOther;
        }

        public static IEnumerable<AmbarEntry> Entries => s_Index.Values;

        // ── tests ──

        /// <summary>Tests only: behave as in an interactive editor attached to <paramref name="root"/>, even in batch mode.</summary>
        internal static void ActivateForTests(string root)
        {
            s_Passive = false;
            s_Generation++;
            Map = new PathMap(root, ProjectDir);
            s_AssetToWs.Clear();
            s_ReadOnly.Clear();
            s_Index = new Dictionary<string, AmbarEntry>();
            Status = null;
        }

        /// <summary>Tests only: `ambar status` on the calling thread, then Apply.</summary>
        internal static AmbarResult RefreshNowForTests()
        {
            var r = AmbarCli.Run(AmbarSettings.Executable, Map != null ? Map.Root : ProjectDir, new List<string> { "status" }, null, 120000);
            if (r.Ok) Apply(StatusReport.From(r.Data));
            s_ReadOnly.Clear();
            return r;
        }

        internal static void DeactivateForTests()
        {
            s_Passive = Application.isBatchMode;
            Reset();
        }
    }
}
