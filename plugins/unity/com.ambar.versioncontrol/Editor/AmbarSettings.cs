// Ambar for Unity. MIT licence, see LICENSE.md.

using System.Collections.Generic;
using System.IO;
using UnityEditor;
using UnityEngine;

namespace Ambar.Unity
{
    /// <summary>Per-machine settings (EditorPrefs). Nothing here is written into the project.</summary>
    public static class AmbarSettings
    {
        const string ExeKey = "Ambar.ExecutablePath";
        const string IntervalKey = "Ambar.RefreshSeconds";
        const string CheckoutTimeoutKey = "Ambar.CheckoutTimeoutSeconds";
        const string OverlayKey = "Ambar.ProjectOverlay";
        const string InspectorKey = "Ambar.InspectorBanner";

        static string DisabledKey => "Ambar.Disabled." + StableHash(Application.dataPath.ToLowerInvariant());

        /// <summary>FNV-1a; string.GetHashCode is not stable across runtimes.</summary>
        static string StableHash(string s)
        {
            uint h = 2166136261;
            foreach (var c in s)
            {
                h ^= c;
                h *= 16777619;
            }
            return h.ToString("x8");
        }

        public static string ExecutablePath
        {
            get => EditorPrefs.GetString(ExeKey, "");
            set
            {
                EditorPrefs.SetString(ExeKey, value ?? "");
                s_Resolved = null;
            }
        }

        /// <summary>Off for this project only.</summary>
        public static bool Enabled
        {
            get => !EditorPrefs.GetBool(DisabledKey, false);
            set => EditorPrefs.SetBool(DisabledKey, !value);
        }

        public static int RefreshSeconds
        {
            get => Mathf.Clamp(EditorPrefs.GetInt(IntervalKey, 15), 5, 600);
            set => EditorPrefs.SetInt(IntervalKey, Mathf.Clamp(value, 5, 600));
        }

        public static int CheckoutTimeoutSeconds
        {
            get => Mathf.Clamp(EditorPrefs.GetInt(CheckoutTimeoutKey, 20), 3, 120);
            set => EditorPrefs.SetInt(CheckoutTimeoutKey, Mathf.Clamp(value, 3, 120));
        }

        public static bool ProjectOverlay
        {
            get => EditorPrefs.GetBool(OverlayKey, true);
            set => EditorPrefs.SetBool(OverlayKey, value);
        }

        public static bool InspectorBanner
        {
            get => EditorPrefs.GetBool(InspectorKey, true);
            set => EditorPrefs.SetBool(InspectorKey, value);
        }

        static string s_Resolved;
        static double s_ResolvedAt = -1000;

        /// <summary>The ambar executable, or null. Re-resolved at most every 30 s. Main thread.</summary>
        public static string Executable
        {
            get
            {
                var now = EditorApplication.timeSinceStartup;
                if (s_Resolved != null && File.Exists(s_Resolved)) return s_Resolved;
                if (now - s_ResolvedAt < 30 && s_Resolved == null && s_ResolvedAt >= 0) return null;
                s_ResolvedAt = now;
                s_Resolved = AmbarCli.FindExecutable(ExecutablePath, out _);
                return s_Resolved;
            }
        }

        public static void ForgetExecutable()
        {
            s_Resolved = null;
            s_ResolvedAt = -1000;
        }
    }

    sealed class AmbarSettingsProvider : SettingsProvider
    {
        string m_Version;
        string m_VersionFor;

        AmbarSettingsProvider() : base("Preferences/Ambar", SettingsScope.User,
            new HashSet<string> { "Ambar", "version control", "lock", "checkout" })
        {
        }

        [SettingsProvider]
        static SettingsProvider Create() => new AmbarSettingsProvider();

        public override void OnGUI(string searchContext)
        {
            EditorGUIUtility.labelWidth = 220;
            GUILayout.Space(6);

            EditorGUI.BeginChangeCheck();
            bool enabled = EditorGUILayout.Toggle(new GUIContent("Enabled for this project",
                "Turns off checkouts, overlays and background refresh for this project on this computer."), AmbarSettings.Enabled);
            if (EditorGUI.EndChangeCheck())
            {
                AmbarSettings.Enabled = enabled;
                AmbarState.Reset();
            }

            EditorGUILayout.BeginHorizontal();
            EditorGUI.BeginChangeCheck();
            var path = EditorGUILayout.DelayedTextField(new GUIContent("ambar executable",
                "Leave empty to use PATH, then ~/.ambar/bin."), AmbarSettings.ExecutablePath);
            if (EditorGUI.EndChangeCheck())
            {
                AmbarSettings.ExecutablePath = path;
                AmbarSettings.ForgetExecutable();
                AmbarState.Reset();
            }
            if (GUILayout.Button("Browse…", GUILayout.Width(80)))
            {
                var picked = EditorUtility.OpenFilePanel("Find ambar", "", Application.platform == RuntimePlatform.WindowsEditor ? "exe" : "");
                if (!string.IsNullOrEmpty(picked))
                {
                    AmbarSettings.ExecutablePath = picked;
                    AmbarSettings.ForgetExecutable();
                    AmbarState.Reset();
                    GUI.FocusControl(null);
                }
            }
            EditorGUILayout.EndHorizontal();

            var exe = AmbarSettings.Executable;
            if (exe == null)
            {
                AmbarCli.FindExecutable(AmbarSettings.ExecutablePath, out var tried);
                EditorGUILayout.HelpBox("ambar was not found. Looked at: " + string.Join(", ", tried) +
                                        "\nInstall Ambar or set the path above.", MessageType.Warning);
            }
            else
            {
                if (m_VersionFor != exe)
                {
                    m_VersionFor = exe;
                    m_Version = AmbarCli.Version(exe) ?? "(no version answer)";
                }
                EditorGUILayout.LabelField("Using", exe + "  —  " + m_Version, EditorStyles.wordWrappedMiniLabel);
            }

            GUILayout.Space(6);
            AmbarSettings.RefreshSeconds = EditorGUILayout.IntSlider(new GUIContent("Background refresh (seconds)",
                "How often the state is refreshed while the editor has focus. It is also refreshed when the editor gets focus."),
                AmbarSettings.RefreshSeconds, 5, 120);
            AmbarSettings.CheckoutTimeoutSeconds = EditorGUILayout.IntSlider(new GUIContent("Checkout timeout (seconds)",
                "How long the editor waits for the server when a file is about to be edited."),
                AmbarSettings.CheckoutTimeoutSeconds, 3, 60);
            EditorGUI.BeginChangeCheck();
            AmbarSettings.ProjectOverlay = EditorGUILayout.Toggle("Badges in the Project window", AmbarSettings.ProjectOverlay);
            AmbarSettings.InspectorBanner = EditorGUILayout.Toggle("Lock line in the Inspector header", AmbarSettings.InspectorBanner);
            if (EditorGUI.EndChangeCheck()) EditorApplication.RepaintProjectWindow();

            GUILayout.Space(10);
            var root = AmbarState.Map?.Root;
            EditorGUILayout.LabelField("Workspace", root ?? "(this project is not inside an Ambar workspace)", EditorStyles.wordWrappedLabel);
            if (GUILayout.Button("Open the Ambar window", GUILayout.Width(200))) AmbarWindow.Open();
        }
    }
}
