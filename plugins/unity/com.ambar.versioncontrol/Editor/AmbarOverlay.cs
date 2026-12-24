// Ambar for Unity. MIT licence, see LICENSE.md.
//
// Small badges in the Project window and one line in the Inspector header. Both read only the cache.

using System.Linq;
using UnityEditor;
using UnityEngine;

namespace Ambar.Unity
{
    public enum Badge
    {
        None,
        Mine,
        LockedByOther,
        Modified,
        Added,
        Outdated,
        Conflict,
    }

    [InitializeOnLoad]
    static class AmbarOverlay
    {
        static GUIStyle s_Letter;

        static AmbarOverlay()
        {
            if (Application.isBatchMode) return;
            EditorApplication.projectWindowItemOnGUI += OnProjectItem;
            Editor.finishedDefaultHeaderGUI += OnInspectorHeader;
        }

        /// <summary>The one badge to draw; the tooltip lists everything else.</summary>
        public static Badge BadgeFor(AmbarEntry e)
        {
            if (e == null) return Badge.None;
            if (e.Conflict) return Badge.Conflict;
            if (e.LockedByOther) return Badge.LockedByOther;
            if (e.Outdated) return Badge.Outdated;
            if (e.State == "added") return Badge.Added;
            if (e.Changed) return Badge.Modified;
            if (e.Mine) return Badge.Mine;
            return Badge.None;
        }

        static (Color color, string letter) Look(Badge b)
        {
            switch (b)
            {
                case Badge.Mine: return (new Color(0.20f, 0.55f, 0.95f), "E");
                case Badge.LockedByOther: return (new Color(0.90f, 0.25f, 0.20f), "L");
                case Badge.Modified: return (new Color(0.95f, 0.65f, 0.10f), "M");
                case Badge.Added: return (new Color(0.25f, 0.75f, 0.30f), "+");
                case Badge.Outdated: return (new Color(0.60f, 0.35f, 0.90f), "O");
                case Badge.Conflict: return (new Color(0.85f, 0.10f, 0.45f), "!");
                default: return (Color.clear, "");
            }
        }

        static void OnProjectItem(string guid, Rect rect)
        {
            if (!AmbarSettings.ProjectOverlay || !AmbarState.Active || Event.current.type != EventType.Repaint && Event.current.type != EventType.MouseMove) return;
            var path = AssetDatabase.GUIDToAssetPath(guid);
            if (string.IsNullOrEmpty(path)) return;
            var e = AmbarState.EntryForAsset(path);
            var badge = BadgeFor(e);
            if (badge == Badge.None) return;

            bool list = rect.height <= 20f;
            float size = list ? 10f : Mathf.Clamp(rect.width * 0.22f, 10f, 16f);
            Rect r;
            if (list)
            {
                // Bottom-left corner of the 16 px icon in list view.
                r = new Rect(rect.x - 2f, rect.y + rect.height - size + 1f, size, size);
            }
            else
            {
                // Bottom-left corner of the thumbnail (grid view: square icon at the top of the rect).
                float icon = rect.width;
                r = new Rect(rect.x + 1f, rect.y + icon - size - 1f, size, size);
            }
            Draw(r, badge, e.Tooltip());
        }

        static void Draw(Rect r, Badge badge, string tooltip)
        {
            var (color, letter) = Look(badge);
            if (Event.current.type == EventType.Repaint)
            {
                EditorGUI.DrawRect(new Rect(r.x - 1, r.y - 1, r.width + 2, r.height + 2), new Color(0, 0, 0, 0.55f));
                EditorGUI.DrawRect(r, color);
                if (s_Letter == null)
                {
                    s_Letter = new GUIStyle(EditorStyles.miniBoldLabel)
                    {
                        alignment = TextAnchor.MiddleCenter,
                        padding = new RectOffset(0, 0, 0, 0),
                        margin = new RectOffset(0, 0, 0, 0),
                        clipping = TextClipping.Overflow,
                    };
                    s_Letter.normal.textColor = Color.white;
                }
                s_Letter.fontSize = Mathf.Max(7, Mathf.RoundToInt(r.height * 0.8f));
                GUI.Label(r, letter, s_Letter);
            }
            // An empty label carries the tooltip.
            GUI.Label(r, new GUIContent("", tooltip));
        }

        // ── Inspector header ──

        static void OnInspectorHeader(Editor editor)
        {
            if (!AmbarSettings.InspectorBanner || !AmbarState.Active || editor == null || editor.targets == null) return;
            var paths = editor.targets.Where(t => t != null && EditorUtility.IsPersistent(t))
                .Select(AssetDatabase.GetAssetPath).Where(p => !string.IsNullOrEmpty(p)).Distinct().ToList();
            if (paths.Count != 1) return; // keep multi-selection quiet
            var path = paths[0];
            var ws = AmbarState.WsPath(path);
            if (ws == null || System.IO.Directory.Exists(AmbarState.Map.ToAbsolute(ws))) return;
            var e = AmbarState.Entry(ws);

            if (e != null && e.LockedByOther)
            {
                EditorGUILayout.HelpBox($"Ambar: locked by {Describe.Holder(e.Lock)}. You cannot edit it until they submit or release it.", MessageType.Warning);
                return;
            }
            if (e != null && e.Conflict)
            {
                EditorGUILayout.HelpBox("Ambar: this file has a conflict. Resolve it in Window > Ambar.", MessageType.Error);
                return;
            }
            bool readOnly = AmbarState.IsReadOnly(AmbarState.Map.ToAbsolute(ws));
            if (readOnly)
            {
                using (new EditorGUILayout.HorizontalScope())
                {
                    var outdated = e != null && e.Outdated ? " A newer revision is on the server." : "";
                    EditorGUILayout.LabelField($"Ambar: read-only until checked out.{outdated}", EditorStyles.wordWrappedMiniLabel);
                    // Unity disables the GUI of files that are not open for edit; this button must stay usable.
                    var wasEnabled = GUI.enabled;
                    GUI.enabled = true;
                    bool pressed = GUILayout.Button("Check out", EditorStyles.miniButton, GUILayout.Width(80));
                    GUI.enabled = wasEnabled;
                    if (pressed)
                    {
                        AmbarAssetProcessor.EnsureWritable(new[] { path }, "Check out");
                        GUIUtility.ExitGUI();
                    }
                }
                return;
            }
            if (e != null && e.Mine)
                EditorGUILayout.LabelField("Ambar: checked out by you.", EditorStyles.miniLabel);
            else if (e != null && e.Outdated)
                EditorGUILayout.LabelField("Ambar: a newer revision is on the server (Get latest).", EditorStyles.miniLabel);
        }
    }
}
