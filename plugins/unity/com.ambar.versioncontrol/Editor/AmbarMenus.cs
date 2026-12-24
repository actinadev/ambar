// Ambar for Unity. MIT licence, see LICENSE.md.
//
// Assets > Ambar (also the Project window context menu), and the History window.

using System.Collections.Generic;
using System.Linq;
using UnityEditor;
using UnityEngine;

namespace Ambar.Unity
{
    static class AmbarMenus
    {
        const string Root = "Assets/Ambar/";

        /// <summary>Workspace paths of the selected assets and folders (folders are expanded by ambar).</summary>
        static List<string> SelectedWs()
        {
            var r = new List<string>();
            foreach (var guid in Selection.assetGUIDs)
            {
                var ws = AmbarState.WsPath(AssetDatabase.GUIDToAssetPath(guid));
                if (ws != null) r.Add(ws);
            }
            return r.Distinct().ToList();
        }

        static bool CanRun() => AmbarState.Active && !AmbarOps.Busy && Selection.assetGUIDs.Length > 0;

        [MenuItem(Root + "Check Out", priority = 2000)]
        static void CheckOut() => AmbarOps.CheckoutAsync(SelectedWs());

        [MenuItem(Root + "Check Out", true)]
        static bool CheckOutValid() => CanRun();

        [MenuItem(Root + "Revert…", priority = 2001)]
        static void Revert() => AmbarOps.Revert(SelectedWs());

        [MenuItem(Root + "Revert…", true)]
        static bool RevertValid() => CanRun();

        [MenuItem(Root + "Release Lock", priority = 2002)]
        static void Release() => AmbarOps.Release(SelectedWs());

        [MenuItem(Root + "Release Lock", true)]
        static bool ReleaseValid() => CanRun();

        [MenuItem(Root + "History", priority = 2020)]
        static void History()
        {
            var ws = SelectedWs();
            AmbarHistoryWindow.Open(ws.Count == 1 ? ws[0] : null);
        }

        [MenuItem(Root + "History", true)]
        static bool HistoryValid() => AmbarState.Active && Selection.assetGUIDs.Length <= 1;

        [MenuItem(Root + "Get Latest", priority = 2040)]
        static void GetLatest() => AmbarOps.Sync();

        [MenuItem(Root + "Get Latest", true)]
        static bool GetLatestValid() => AmbarState.Active && !AmbarOps.Busy;

        [MenuItem(Root + "Open Ambar Window", priority = 2041)]
        static void OpenWindow() => AmbarWindow.Open();
    }

    public sealed class AmbarHistoryWindow : EditorWindow
    {
        [SerializeField] string m_Path;
        List<ChangeInfo> m_Changes;
        AmbarError m_Error;
        long m_Expanded = -1;
        string m_Detail;
        Vector2 m_Scroll;

        public static void Open(string wsPath)
        {
            var w = CreateInstance<AmbarHistoryWindow>();
            w.m_Path = wsPath;
            w.titleContent = new GUIContent(string.IsNullOrEmpty(wsPath) ? "Ambar history" : "History: " + System.IO.Path.GetFileName(wsPath));
            w.minSize = new Vector2(420, 240);
            w.Show();
            w.Load();
        }

        void Load()
        {
            m_Changes = null;
            m_Error = null;
            if (!AmbarState.Active)
            {
                m_Error = AmbarError.Local("not_a_workspace", "This project is not inside an Ambar workspace.");
                return;
            }
            AmbarOps.History(m_Path, (list, err) =>
            {
                m_Changes = list;
                m_Error = err;
                Repaint();
            });
        }

        void OnGUI()
        {
            using (new EditorGUILayout.HorizontalScope(EditorStyles.toolbar))
            {
                GUILayout.Label(string.IsNullOrEmpty(m_Path) ? "Whole project" : m_Path, EditorStyles.miniLabel);
                GUILayout.FlexibleSpace();
                using (new EditorGUI.DisabledScope(AmbarOps.Busy))
                    if (GUILayout.Button("Reload", EditorStyles.toolbarButton)) Load();
            }
            if (m_Error != null)
            {
                EditorGUILayout.HelpBox(m_Error.Describe(), MessageType.Error);
                return;
            }
            if (m_Changes == null)
            {
                EditorGUILayout.LabelField(AmbarOps.Busy ? "Loading…" : "No history loaded.");
                return;
            }
            if (m_Changes.Count == 0)
            {
                EditorGUILayout.LabelField("No changes yet.");
                return;
            }
            m_Scroll = EditorGUILayout.BeginScrollView(m_Scroll);
            foreach (var c in m_Changes)
            {
                using (new EditorGUILayout.HorizontalScope())
                {
                    GUILayout.Label("#" + c.Change, EditorStyles.boldLabel, GUILayout.Width(56));
                    var who = c.User + (string.IsNullOrEmpty(c.Agent) ? "" : $" (AI: {c.Agent})");
                    GUILayout.Label(who, GUILayout.Width(150));
                    GUILayout.Label(Describe.Time(c.Time), EditorStyles.miniLabel, GUILayout.Width(100));
                    GUILayout.Label(new GUIContent(c.Message.Split('\n')[0], c.Message));
                    if (GUILayout.Button(m_Expanded == c.Change ? "▲" : $"{c.Files} file(s)", EditorStyles.miniButton, GUILayout.Width(70)))
                        Toggle(c.Change);
                }
                if (m_Expanded == c.Change)
                    EditorGUILayout.HelpBox(m_Detail ?? "Loading…", MessageType.None);
            }
            EditorGUILayout.EndScrollView();
        }

        void Toggle(long change)
        {
            if (m_Expanded == change)
            {
                m_Expanded = -1;
                return;
            }
            m_Expanded = change;
            m_Detail = null;
            AmbarOps.Show(change, (data, err) =>
            {
                if (m_Expanded != change) return;
                if (err != null) m_Detail = err.Describe();
                else
                {
                    var lines = new List<string>();
                    if (!string.IsNullOrEmpty(data["message"].Str())) lines.Add(data["message"].Str() + "\n");
                    foreach (var f in data["changed"].Items)
                    {
                        var moved = f["moved_from"].StrOrNull();
                        lines.Add($"{f["op"].Str()}  {f["path"].Str()}{(moved != null ? $"  (from {moved})" : "")}  {Describe.Bytes(f["size"].Long())}");
                    }
                    m_Detail = string.Join("\n", lines);
                }
                Repaint();
            });
        }
    }
}
