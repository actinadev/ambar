// Ambar for Unity. MIT licence, see LICENSE.md.
//
// End-to-end scenario against a real `ambar` executable: a private server, two users, two workspaces.
// Plain C# (no NUnit, no UnityEditor) so it also runs outside Unity. Throws on the first failure.

using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Threading;

namespace Ambar.Unity.Tests
{
    public sealed class AmbarScenario : IDisposable
    {
        readonly string m_Exe;
        readonly string m_Tmp;
        readonly Action<string> m_Log;
        Process m_Host;
        int m_Port;

        public string HomeA => Path.Combine(m_Tmp, "homeA");
        public string HomeB => Path.Combine(m_Tmp, "homeB");
        public string WsA => Path.Combine(m_Tmp, "A");
        public string WsB => Path.Combine(m_Tmp, "B");

        public AmbarScenario(string exe, string tmp, Action<string> log)
        {
            m_Exe = exe;
            m_Tmp = tmp;
            m_Log = log ?? (_ => { });
        }

        static void Check(bool ok, string what)
        {
            if (!ok) throw new Exception("Check failed: " + what);
        }

        AmbarResult As(string home, string dir, List<string> args, IList<string> stdin = null, int timeoutMs = 120000)
        {
            AmbarCli.ExtraEnvironment["AMBAR_HOME"] = home;
            AmbarCli.ExtraEnvironment["AMBAR_NO_BROWSER"] = "1";
            var r = AmbarCli.Run(m_Exe, dir, args, stdin, timeoutMs);
            m_Log($"[{Path.GetFileName(home)}] ambar {string.Join(" ", args)} -> exit {r.ExitCode}, ok={r.Ok}" +
                  (r.Ok ? "" : $" error={r.Error.Code}: {r.Error.Message}"));
            return r;
        }

        AmbarResult Must(string home, string dir, List<string> args, IList<string> stdin = null)
        {
            var r = As(home, dir, args, stdin);
            if (!r.Ok) throw new Exception($"ambar {string.Join(" ", args)} failed: {r.Error.Describe()}\n{r.Stderr}");
            return r;
        }

        /// Both accounts of this throwaway server use it.
        const string Password = "scenario only";

        /// AmbarCli never handles passwords, so this runs the program itself.
        void Join(string home, string link, string name)
        {
            var psi = new ProcessStartInfo
            {
                FileName = m_Exe,
                Arguments = string.Join(" ", new[] { "--json", "join", link, "--name", name, "--password-stdin" }.Select(AmbarCli.QuoteArg)),
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardOutput = true,
                RedirectStandardInput = true,
            };
            psi.EnvironmentVariables["AMBAR_HOME"] = home;
            using (var p = Process.Start(psi))
            {
                p.StandardInput.WriteLine(Password);
                p.StandardInput.Close();
                var env = AmbarCli.ParseEnvelope(p.StandardOutput.ReadToEnd());
                p.WaitForExit();
                if (!env.Ok) throw new Exception("ambar join failed: " + env.Error.Describe());
            }
        }

        static int FreePort()
        {
            var l = new TcpListener(IPAddress.Loopback, 0);
            l.Start();
            int port = ((IPEndPoint)l.LocalEndpoint).Port;
            l.Stop();
            return port;
        }

        static void Write(string path, string text)
        {
            Directory.CreateDirectory(Path.GetDirectoryName(path));
            File.WriteAllText(path, text, new UTF8Encoding(false));
        }

        static bool ReadOnly(string path) => (File.GetAttributes(path) & FileAttributes.ReadOnly) != 0;

        public void StartServer()
        {
            Directory.CreateDirectory(m_Tmp);
            int port = m_Port = FreePort();
            var psi = new ProcessStartInfo
            {
                FileName = m_Exe,
                Arguments = string.Join(" ", new[] { "--json", "host", "--data", Path.Combine(m_Tmp, "server"), "--name", "scenario", "--user", "alice", "--port", port.ToString(), "--address", "127.0.0.1", "--password-stdin" }
                    .Select(AmbarCli.QuoteArg)),
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                RedirectStandardInput = true,
            };
            psi.EnvironmentVariables["AMBAR_HOME"] = HomeA;
            m_Host = Process.Start(psi);
            var first = new ManualResetEvent(false);
            string summary = null;
            var errors = new StringBuilder();
            m_Host.OutputDataReceived += (_, e) =>
            {
                if (e.Data != null && summary == null && e.Data.TrimStart().StartsWith("{"))
                {
                    summary = e.Data;
                    first.Set();
                }
            };
            m_Host.ErrorDataReceived += (_, e) =>
            {
                if (e.Data != null) lock (errors) errors.AppendLine(e.Data);
            };
            m_Host.StandardInput.WriteLine(Password);
            m_Host.StandardInput.Flush();
            m_Host.BeginOutputReadLine();
            m_Host.BeginErrorReadLine();
            if (!first.WaitOne(90000))
                throw new Exception("ambar host printed no summary within 90 s. stderr:\n" + errors);
            var env = AmbarCli.ParseEnvelope(summary);
            if (!env.Ok) throw new Exception("ambar host failed: " + env.Error.Describe());
            m_Log($"server on port {port}: {summary}");
        }

        public void Run()
        {
            StartServer();

            // Bob joins with an invite.
            var invite = Must(HomeA, m_Tmp, new List<string> { "invite", "bob" });
            var link = LoopbackInvite(invite.Data["link"].Str());
            Join(HomeB, link, "bob");

            // Alice: a small Unity-like project becomes a workspace.
            Write(Path.Combine(WsA, "ProjectSettings", "ProjectVersion.txt"), "m_EditorVersion: 6000.2.7f2\n");
            Write(Path.Combine(WsA, "Assets", "Hero.prefab"), "%YAML 1.1\n--- !u!1 &1\nGameObject:\n  m_Name: Hero\n");
            Write(Path.Combine(WsA, "Assets", "Hero.prefab.meta"), "fileFormatVersion: 2\nguid: 0123456789abcdef0123456789abcdef\n");
            Write(Path.Combine(WsA, "Assets", "Notes.txt"), "text is never locked\n");
            Must(HomeA, WsA, new List<string> { "create", "--name", "game", "--engine", "unity" });
            Check(PathMap.FindWorkspaceRoot(Path.Combine(WsA, "Assets")) != null, "FindWorkspaceRoot finds the new workspace");

            // State of a new asset.
            var st = StatusReport.From(Must(HomeA, WsA, new List<string> { "status" }).Data);
            var map = new PathMap(st.Workspace.Root, WsA);
            Check(map.FromAbsolute(Path.Combine(WsA, "Assets", "Hero.prefab")) == "Assets/Hero.prefab", "path mapping: " + st.Workspace.Root);
            var idx = StatusIndex.Build(st);
            idx.TryGetValue(PathMap.Key("Assets/Hero.prefab"), out var hero);
            Check(hero != null && hero.State == "added", "new prefab is 'added'");
            Check(hero.File.Lockable, "a .prefab is lockable");
            Check(StatusIndex.NotEditableReason("Assets/Hero.prefab", hero, ReadOnly(Path.Combine(WsA, "Assets", "Hero.prefab"))) == null,
                "a new asset is editable");

            // Submit with absolute paths on stdin (asset + .meta together).
            var paths = new[] { "Assets/Hero.prefab", "Assets/Hero.prefab.meta", "Assets/Notes.txt" }.Select(map.ToAbsolute).ToList();
            var sub = SubmitReport.From(Must(HomeA, WsA, new List<string> { "submit", "-m", "First hero" }, paths).Data);
            Check(sub.Change >= 1 && sub.Files == 3, $"submit made change {sub.Change} with {sub.Files} files");
            var heroA = Path.Combine(WsA, "Assets", "Hero.prefab");
            Check(ReadOnly(heroA), "a submitted lockable file is read-only");
            Check(!ReadOnly(Path.Combine(WsA, "Assets", "Notes.txt")), "a text file stays writable");
            st = StatusReport.From(Must(HomeA, WsA, new List<string> { "status" }).Data);
            idx = StatusIndex.Build(st);
            var reason = StatusIndex.NotEditableReason("Assets/Hero.prefab", Lookup(idx, "Assets/Hero.prefab"), ReadOnly(heroA));
            Check(reason != null && reason.Contains("read-only"), "not checked out -> not open for edit: " + reason);

            // Bob clones and checks the prefab out.
            Must(HomeB, m_Tmp, new List<string> { "clone", "game", WsB });
            var heroB = Path.Combine(WsB, "Assets", "Hero.prefab");
            Check(File.Exists(heroB) && ReadOnly(heroB), "bob has a read-only prefab");
            var edit = EditReport.From(Must(HomeB, WsB, new List<string> { "edit" }, new List<string> { heroB }).Data);
            Check(edit.Done.Count == 1 && !ReadOnly(heroB), "bob checked it out");

            // Alice sees the lock, with the right message, and cannot check it out.
            st = StatusReport.From(Must(HomeA, WsA, new List<string> { "status" }).Data);
            Check(st.Others.Any(l => l.User == "bob" && l.Path == "Assets/Hero.prefab"), "alice sees bob's lock in status.others");
            idx = StatusIndex.Build(st);
            var e = Lookup(idx, "Assets/Hero.prefab");
            Check(e != null && e.LockedByOther, "index: locked by other");
            reason = StatusIndex.NotEditableReason("Assets/Hero.prefab", e, ReadOnly(heroA));
            Check(reason != null && reason.Contains("locked by bob"), "IsOpenForEdit message names bob: " + reason);
            var denied = As(HomeA, WsA, new List<string> { "edit" }, new List<string> { heroA });
            Check(!denied.Ok && denied.Error.Code == "locked" || denied.Ok && EditReport.From(denied.Data).Denied.Count == 1,
                "alice's checkout is refused while bob holds the lock");
            Check(ReadOnly(heroA), "the refused file stays read-only");

            // Bob changes and submits; alice gets latest, then checks out.
            File.WriteAllText(heroB, "%YAML 1.1\n--- !u!1 &1\nGameObject:\n  m_Name: Hero2\n");
            Must(HomeB, WsB, new List<string> { "submit", "-m", "Rename hero" }, new List<string> { heroB });
            st = StatusReport.From(Must(HomeA, WsA, new List<string> { "status" }).Data);
            Check(st.IncomingTotal >= 1 && Lookup(StatusIndex.Build(st), "Assets/Hero.prefab")?.Outdated == true, "alice sees the newer revision");
            var sync = SyncReport.From(Must(HomeA, WsA, new List<string> { "sync" }).Data);
            Check(sync.Updated >= 1 && File.ReadAllText(heroA).Contains("Hero2"), "sync brought bob's version");
            edit = EditReport.From(Must(HomeA, WsA, new List<string> { "edit" }, new List<string> { heroA }).Data);
            Check(edit.Done.Count == 1 && !ReadOnly(heroA), "alice checked it out after bob's submit");
            st = StatusReport.From(Must(HomeA, WsA, new List<string> { "status" }).Data);
            e = Lookup(StatusIndex.Build(st), "Assets/Hero.prefab");
            Check(e != null && e.Mine, "alice's status shows the file as hers");
            Check(StatusIndex.NotEditableReason("Assets/Hero.prefab", e, ReadOnly(heroA)) == null, "checked out -> open for edit");

            // Release and revert behave.
            Must(HomeA, WsA, new List<string> { "unlock" }, new List<string> { heroA });
            st = StatusReport.From(Must(HomeA, WsA, new List<string> { "status" }).Data);
            Check(st.CheckedOut.Count == 0, "unlock released the lock");
            var hist = ChangeInfo.ListFrom(Must(HomeA, WsA, new List<string> { "history", heroA, "--limit", "10" }).Data);
            Check(hist.Count == 2 && hist.Any(h => h.User == "bob"), "history of the prefab has both changes");
        }

        /// <summary>
        /// The test server listens on loopback only, which invites do not advertise: point the link at
        /// 127.0.0.1 and the test port, keeping the code and the certificate fingerprint.
        /// </summary>
        string LoopbackInvite(string link)
        {
            const string prefix = "ambar://join/";
            Check(link.StartsWith(prefix), "invite link: " + link);
            var b64 = link.Substring(prefix.Length).Replace('-', '+').Replace('_', '/');
            while (b64.Length % 4 != 0) b64 += "=";
            var inv = Json.Parse(Encoding.UTF8.GetString(Convert.FromBase64String(b64)));
            var json = "{\"a\":[\"127.0.0.1\"],\"p\":" + m_Port + ",\"f\":" + Json.Quote(inv["f"].Str()) +
                       ",\"c\":" + Json.Quote(inv["c"].Str()) + ",\"n\":" + Json.Quote(inv["n"].Str()) + "}";
            var enc = Convert.ToBase64String(Encoding.UTF8.GetBytes(json)).TrimEnd('=').Replace('+', '-').Replace('/', '_');
            return prefix + enc;
        }

        static AmbarEntry Lookup(Dictionary<string, AmbarEntry> idx, string ws) =>
            idx.TryGetValue(PathMap.Key(ws), out var e) ? e : null;

        public void Dispose()
        {
            AmbarCli.ExtraEnvironment.Remove("AMBAR_HOME");
            AmbarCli.ExtraEnvironment.Remove("AMBAR_NO_BROWSER");
            if (m_Host != null)
            {
                try
                {
                    if (!m_Host.HasExited) m_Host.Kill();
                    m_Host.WaitForExit(5000);
                }
                catch (Exception)
                {
                    // Already gone.
                }
                m_Host.Dispose();
                m_Host = null;
            }
        }
    }
}
