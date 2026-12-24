// Ambar for Unity. MIT licence, see LICENSE.md.
//
// Window > Ambar: pending changes with check boxes, message, Submit, Get latest, locks, conflicts.

using System;
using System.Collections.Generic;
using System.Linq;
using UnityEditor;
using UnityEngine;

namespace Ambar.Unity
{
    public sealed class AmbarWindow : EditorWindow
    {
        [SerializeField] string m_Message = "";
        [SerializeField] List<string> m_Excluded = new List<string>();
        [SerializeField] bool m_ShowMine = true;
        [SerializeField] bool m_ShowOthers = true;
        [SerializeField] bool m_ShowIncoming;
        Vector2 m_Scroll;
        Vector2 m_ChangesScroll;
        GUIStyle m_Badge;

        [MenuItem("Window/Ambar", priority = 2100)]
        public static void Open()
        {
            var w = GetWindow<AmbarWindow>();
            w.titleContent = new GUIContent("Ambar");
            w.minSize = new Vector2(360, 300);
            w.Show();
            AmbarState.RequestRefresh();
        }

        void OnEnable()
        {
            titleContent = new GUIContent("Ambar");
            AmbarState.Changed += Repaint;
            AmbarOps.Finished += Repaint;
        }

        void OnDisable()
        {
            AmbarState.Changed -= Repaint;
            AmbarOps.Finished -= Repaint;
        }

        void OnFocus() => AmbarState.RequestRefresh(0.5);

        bool IsIncluded(string ws) => !m_Excluded.Contains(PathMap.Key(ws));

        void SetIncluded(string ws, bool on)
        {
            var k = PathMap.Key(ws);
            if (on) m_Excluded.Remove(k);
            else if (!m_Excluded.Contains(k)) m_Excluded.Add(k);
        }

        void OnGUI()
        {
            DrawToolbar();
            if (Application.isBatchMode) return;

            if (!AmbarSettings.Enabled)
            {
                EditorGUILayout.HelpBox("Ambar is turned off for this project (Preferences > Ambar).", MessageType.Info);
                return;
            }
            if (AmbarState.Map == null)
            {
                EditorGUILayout.HelpBox("This Unity project is not inside an Ambar workspace.\n\n" +
                                        "Open Ambar to create a project from this folder or to get one from a server; " +
                                        "or in a terminal: ambar create  (or ambar clone <project>).", MessageType.Info);
                if (GUILayout.Button("Open Ambar", GUILayout.Width(140))) AmbarOps.OpenAmbarApp();
                DrawError();
                return;
            }

            DrawError();
            if (!string.IsNullOrEmpty(AmbarOps.LastMessage))
            {
                using (new EditorGUILayout.HorizontalScope())
                {
                    EditorGUILayout.HelpBox(AmbarOps.LastMessage, AmbarOps.LastMessageType);
                    if (GUILayout.Button("×", GUILayout.Width(20))) AmbarOps.ClearMessage();
                }
            }

            var s = AmbarState.Status;
            if (s == null)
            {
                EditorGUILayout.LabelField(AmbarState.Refreshing ? "Reading the workspace…" : "No status yet.");
                return;
            }

            m_Scroll = EditorGUILayout.BeginScrollView(m_Scroll);
            DrawConflicts(s);
            DrawChanges(s);
            DrawSubmit(s);
            DrawMine(s);
            DrawOthers(s);
            DrawIncoming(s);
            foreach (var n in s.Notes) EditorGUILayout.HelpBox(n, MessageType.None);
            EditorGUILayout.EndScrollView();
        }

        void DrawToolbar()
        {
            using (new EditorGUILayout.HorizontalScope(EditorStyles.toolbar))
            {
                using (new EditorGUI.DisabledScope(AmbarOps.Busy || AmbarState.Map == null))
                {
                    if (GUILayout.Button(new GUIContent("Refresh", "Read the workspace state again"), EditorStyles.toolbarButton))
                        AmbarState.Refresh();
                    var s = AmbarState.Status;
                    var incoming = s?.IncomingTotal ?? 0;
                    var label = incoming > 0 ? $"Get latest ({incoming})" : "Get latest";
                    if (GUILayout.Button(new GUIContent(label, "Download what others submitted (sync)"), EditorStyles.toolbarButton))
                        AmbarOps.Sync();
                }
                if (GUILayout.Button(new GUIContent("Open Ambar", "The full Ambar app: history, shelves, trash, users, invites"), EditorStyles.toolbarButton))
                    AmbarOps.OpenAmbarApp();
                GUILayout.FlexibleSpace();
                GUILayout.Label(StatusLine(), EditorStyles.miniLabel);
                if (GUILayout.Button(new GUIContent("…", "Preferences > Ambar"), EditorStyles.toolbarButton, GUILayout.Width(22)))
                    SettingsService.OpenUserPreferences("Preferences/Ambar");
            }
        }

        static string StatusLine()
        {
            if (AmbarOps.Busy) return AmbarOps.BusyLabel + "…";
            var s = AmbarState.Status;
            if (s == null) return AmbarState.Refreshing ? "refreshing…" : "";
            var w = s.Workspace;
            var online = s.Online ? "online" : "OFFLINE";
            var at = s.Head > s.SyncedTo ? $"at {s.SyncedTo} of {s.Head}" : $"at {s.SyncedTo}";
            return $"{w.ProjectName} · {w.User} · {online} · {at}{(AmbarState.Refreshing ? " · …" : "")}";
        }

        void DrawError()
        {
            var e = AmbarState.LastError;
            if (e == null) return;
            EditorGUILayout.HelpBox(e.Describe(), e.Code == "offline" ? MessageType.Warning : MessageType.Error);
        }

        GUIStyle BadgeStyle()
        {
            if (m_Badge == null)
            {
                m_Badge = new GUIStyle(EditorStyles.miniBoldLabel) { alignment = TextAnchor.MiddleCenter, fixedWidth = 18 };
            }
            return m_Badge;
        }

        static string StateLetter(AmbarFile f)
        {
            switch (f.State)
            {
                case "added": return "+";
                case "modified": return "M";
                case "deleted": return "−";
                case "moved": return "→";
                case "conflict": return "!";
                default: return "·";
            }
        }

        // ── sections ──

        void DrawConflicts(StatusReport s)
        {
            var conflicts = s.Changes.Where(f => f.State == "conflict").ToList();
            if (conflicts.Count == 0) return;
            EditorGUILayout.Space(4);
            EditorGUILayout.LabelField($"Conflicts ({conflicts.Count})", EditorStyles.boldLabel);
            EditorGUILayout.HelpBox("These files changed both here and on the server. Text files contain conflict markers: " +
                                    "edit them, then choose Mark merged. Binary files: keep yours or take theirs.", MessageType.Warning);
            foreach (var f in conflicts)
            {
                using (new EditorGUILayout.HorizontalScope())
                {
                    PathLabel(f.Path);
                    using (new EditorGUI.DisabledScope(AmbarOps.Busy))
                    {
                        if (GUILayout.Button(new GUIContent("Keep mine", "Keep my bytes, based on the server's latest"), EditorStyles.miniButtonLeft, GUILayout.Width(72)))
                            AmbarOps.Resolve(new[] { f.Path }, "mine");
                        if (GUILayout.Button(new GUIContent("Take theirs", "My version goes to .ambar/trash"), EditorStyles.miniButtonMid, GUILayout.Width(76)))
                            AmbarOps.Resolve(new[] { f.Path }, "theirs");
                        if (GUILayout.Button(new GUIContent("Mark merged", "I removed the conflict markers by hand"), EditorStyles.miniButtonRight, GUILayout.Width(84)))
                            AmbarOps.Resolve(new[] { f.Path }, "merged");
                    }
                }
            }
        }

        void DrawChanges(StatusReport s)
        {
            EditorGUILayout.Space(4);
            using (new EditorGUILayout.HorizontalScope())
            {
                EditorGUILayout.LabelField($"Changes ({s.Changes.Count})", EditorStyles.boldLabel);
                GUILayout.FlexibleSpace();
                if (s.Changes.Count > 0)
                {
                    if (GUILayout.Button("All", EditorStyles.miniButtonLeft, GUILayout.Width(36))) m_Excluded.Clear();
                    if (GUILayout.Button("None", EditorStyles.miniButtonRight, GUILayout.Width(44)))
                        foreach (var f in s.Changes) SetIncluded(f.Path, false);
                }
            }
            if (s.Changes.Count == 0)
            {
                EditorGUILayout.LabelField("Nothing changed here.", EditorStyles.miniLabel);
                return;
            }

            float height = Mathf.Min(s.Changes.Count * 20f + 6f, Mathf.Max(120f, position.height * 0.4f));
            m_ChangesScroll = EditorGUILayout.BeginScrollView(m_ChangesScroll, GUILayout.Height(height));
            foreach (var f in s.Changes.OrderBy(f => f.Path, StringComparer.OrdinalIgnoreCase))
            {
                using (new EditorGUILayout.HorizontalScope())
                {
                    bool on = IsIncluded(f.Path);
                    bool now = EditorGUILayout.Toggle(on, GUILayout.Width(16));
                    if (now != on)
                    {
                        SetIncluded(f.Path, now);
                        // An asset and its .meta travel together.
                        var partner = PathMap.MetaPartner(f.Path);
                        if (s.Changes.Any(c => string.Equals(c.Path, partner, StringComparison.OrdinalIgnoreCase))) SetIncluded(partner, now);
                    }
                    GUILayout.Label(new GUIContent(StateLetter(f), f.State), BadgeStyle());
                    var tip = f.State + (f.MovedFrom != null ? $" from {f.MovedFrom}" : "");
                    if (f.Lock != null) tip += "\n" + (f.Lock.Mine ? "Checked out by you" : "Locked by " + Describe.Holder(f.Lock));
                    foreach (var w in f.Warnings) tip += "\n⚠ " + Describe.Warning(w);
                    PathLabel(f.Path, tip, f.Warnings.Count > 0 || f.LockedByOther);
                    if (f.Warnings.Count > 0 || f.LockedByOther)
                        GUILayout.Label(new GUIContent("⚠", tip), GUILayout.Width(16));
                    RowMenu(f.Path, f);
                }
            }
            EditorGUILayout.EndScrollView();
        }

        void DrawSubmit(StatusReport s)
        {
            if (s.Changes.Count == 0) return;
            var selected = s.Changes.Where(f => IsIncluded(f.Path) && f.State != "conflict").Select(f => f.Path).ToList();
            EditorGUILayout.Space(2);
            EditorGUILayout.LabelField("Message", EditorStyles.miniBoldLabel);
            m_Message = EditorGUILayout.TextArea(m_Message, GUILayout.MinHeight(44));
            using (new EditorGUILayout.HorizontalScope())
            {
                var conflicts = s.Changes.Count(f => f.State == "conflict");
                if (conflicts > 0) GUILayout.Label($"{conflicts} conflict(s) must be resolved first.", EditorStyles.miniLabel);
                GUILayout.FlexibleSpace();
                using (new EditorGUI.DisabledScope(AmbarOps.Busy || selected.Count == 0 || string.IsNullOrWhiteSpace(m_Message) || conflicts > 0 || !s.Online))
                {
                    if (GUILayout.Button($"Submit {selected.Count} file(s)", GUILayout.Width(150), GUILayout.Height(24)))
                    {
                        AmbarOps.Submit(selected, m_Message, ok =>
                        {
                            if (!ok) return;
                            m_Message = "";
                            m_Excluded.Clear();
                            Repaint();
                        });
                        GUIUtility.ExitGUI();
                    }
                }
            }
            if (!s.Online) EditorGUILayout.LabelField("The server is offline: submit is not possible right now.", EditorStyles.miniLabel);
        }

        void DrawMine(StatusReport s)
        {
            if (s.CheckedOut.Count == 0) return;
            EditorGUILayout.Space(6);
            m_ShowMine = EditorGUILayout.Foldout(m_ShowMine, $"Checked out by you, unchanged ({s.CheckedOut.Count})", true);
            if (!m_ShowMine) return;
            foreach (var f in s.CheckedOut)
            {
                using (new EditorGUILayout.HorizontalScope())
                {
                    PathLabel(f.Path);
                    using (new EditorGUI.DisabledScope(AmbarOps.Busy))
                        if (GUILayout.Button(new GUIContent("Release", "Unlock it so others can edit it"), EditorStyles.miniButton, GUILayout.Width(60)))
                            AmbarOps.Release(new[] { f.Path });
                }
            }
        }

        void DrawOthers(StatusReport s)
        {
            if (s.Others.Count == 0) return;
            EditorGUILayout.Space(6);
            m_ShowOthers = EditorGUILayout.Foldout(m_ShowOthers, $"Locked by others ({s.Others.Count})", true);
            if (!m_ShowOthers) return;
            foreach (var l in s.Others.OrderBy(l => l.User).ThenBy(l => l.Path))
            {
                using (new EditorGUILayout.HorizontalScope())
                {
                    var who = Describe.Holder(l.ToView());
                    PathLabel(l.Path, "Locked by " + who);
                    var name = l.User + (string.IsNullOrEmpty(l.Agent) ? "" : $" (AI: {l.Agent})");
                    GUILayout.Label(new GUIContent(name, who), EditorStyles.miniLabel, GUILayout.MaxWidth(180));
                }
            }
        }

        void DrawIncoming(StatusReport s)
        {
            if (s.IncomingTotal == 0) return;
            EditorGUILayout.Space(6);
            m_ShowIncoming = EditorGUILayout.Foldout(m_ShowIncoming, $"Newer on the server ({s.IncomingTotal})", true);
            if (!m_ShowIncoming) return;
            foreach (var i in s.Incoming.Take(200))
            {
                using (new EditorGUILayout.HorizontalScope())
                {
                    PathLabel(i.Path);
                    GUILayout.Label(i.Deleted ? $"deleted in {i.Rev}" : $"change {i.Rev}", EditorStyles.miniLabel, GUILayout.Width(100));
                }
            }
            if (s.IncomingTotal > s.Incoming.Count)
                EditorGUILayout.LabelField($"… and {s.IncomingTotal - s.Incoming.Count} more", EditorStyles.miniLabel);
        }

        // ── rows ──

        static void PathLabel(string wsPath, string tooltip = null, bool warn = false)
        {
            var asset = AmbarState.AssetPath(wsPath);
            var style = warn ? EditorStyles.boldLabel : EditorStyles.label;
            var content = new GUIContent(wsPath, tooltip ?? wsPath);
            if (GUILayout.Button(content, style, GUILayout.MinWidth(80)) && asset != null)
            {
                var obj = AssetDatabase.LoadMainAssetAtPath(asset);
                if (obj != null)
                {
                    EditorGUIUtility.PingObject(obj);
                    Selection.activeObject = obj;
                }
            }
        }

        static void RowMenu(string wsPath, AmbarFile f)
        {
            if (!GUILayout.Button("⋯", EditorStyles.miniButton, GUILayout.Width(22))) return;
            var menu = new GenericMenu();
            menu.AddItem(new GUIContent("Revert…"), false, () => AmbarOps.Revert(new[] { wsPath }));
            if (f.Lockable && !(f.Lock?.Mine ?? false))
                menu.AddItem(new GUIContent("Check out"), false, () => AmbarOps.CheckoutAsync(new[] { wsPath }));
            if (f.Lock != null && f.Lock.Mine)
                menu.AddItem(new GUIContent("Release lock"), false, () => AmbarOps.Release(new[] { wsPath }));
            menu.AddItem(new GUIContent("History"), false, () => AmbarHistoryWindow.Open(wsPath));
            var asset = AmbarState.AssetPath(wsPath);
            if (asset != null && f.State != "deleted")
                menu.AddItem(new GUIContent("Show in Explorer"), false, () => EditorUtility.RevealInFinder(asset));
            menu.ShowAsContext();
        }
    }
}
