// Ambar for Unity. MIT licence, see LICENSE.md.
//
// Runs the `ambar` executable with --json and reads the envelope
// {"ok":true,"data":…} / {"ok":false,"error":{code,message,hint,paths}} (docs/DESIGN.md §8).
// No Unity dependency, so the same code runs in the unit tests.

using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Text;
using System.Threading;
using System.Threading.Tasks;

namespace Ambar.Unity
{
    public sealed class AmbarResult
    {
        public bool Ok;
        public JNode Data = JNode.Null;
        public AmbarError Error;
        /// <summary>-1 when the process did not run or did not finish.</summary>
        public int ExitCode = -1;
        public string Stderr = "";

        /// <summary>Exit code 3: done, but something needs a human (conflicts, skipped or denied files).</summary>
        public bool NeedsAttention => ExitCode == 3;

        public string ErrorCode => Error?.Code ?? "";

        public static AmbarResult Fail(string code, string message, string hint = null) =>
            new AmbarResult { Ok = false, Error = AmbarError.Local(code, message, hint) };
    }

    public static class AmbarCli
    {
        /// <summary>Error codes made up by the plugin, never sent by ambar itself.</summary>
        public const string NotInstalled = "not_installed";
        public const string Timeout = "timeout";
        public const string Cancelled = "cancelled";
        public const string BadOutput = "bad_output";

        /// <summary>Extra environment for the child (tests point AMBAR_HOME somewhere else).</summary>
        public static readonly Dictionary<string, string> ExtraEnvironment = new Dictionary<string, string>();

        static bool IsWindows => Path.DirectorySeparatorChar == '\\';

        static string ExeName => IsWindows ? "ambar.exe" : "ambar";

        /// <summary>
        /// The executable to run: the configured path, then PATH, then $AMBAR_HOME/bin and ~/.ambar/bin.
        /// Returns null when none exists; <paramref name="tried"/> lists the places looked at.
        /// </summary>
        public static string FindExecutable(string configured, out List<string> tried)
        {
            tried = new List<string>();
            if (!string.IsNullOrWhiteSpace(configured))
            {
                var c = Environment.ExpandEnvironmentVariables(configured.Trim().Trim('"'));
                tried.Add(c);
                if (File.Exists(c)) return Path.GetFullPath(c);
                if (Directory.Exists(c) && File.Exists(Path.Combine(c, ExeName))) return Path.GetFullPath(Path.Combine(c, ExeName));
            }

            var pathVar = Environment.GetEnvironmentVariable("PATH") ?? "";
            foreach (var dir in pathVar.Split(Path.PathSeparator))
            {
                var d = dir.Trim().Trim('"');
                if (d.Length == 0) continue;
                string candidate;
                try
                {
                    candidate = Path.Combine(d, ExeName);
                }
                catch (ArgumentException)
                {
                    continue;
                }
                if (File.Exists(candidate)) return candidate;
            }
            tried.Add("PATH");

            var homes = new List<string>();
            var ambarHome = Environment.GetEnvironmentVariable("AMBAR_HOME");
            if (!string.IsNullOrEmpty(ambarHome)) homes.Add(ambarHome);
            var user = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
            if (string.IsNullOrEmpty(user)) user = Environment.GetEnvironmentVariable("HOME") ?? "";
            if (user.Length > 0) homes.Add(Path.Combine(user, ".ambar"));
            foreach (var h in homes)
            {
                var candidate = Path.Combine(h, "bin", ExeName);
                tried.Add(candidate);
                if (File.Exists(candidate)) return candidate;
            }
            return null;
        }

        /// <summary>Quotes one argument the way CommandLineToArgvW and the Rust runtime split it.</summary>
        public static string QuoteArg(string a)
        {
            if (a == null) a = "";
            if (a.Length > 0 && a.IndexOfAny(new[] { ' ', '\t', '\n', '\v', '"' }) < 0) return a;
            var sb = new StringBuilder("\"");
            int backslashes = 0;
            foreach (var c in a)
            {
                if (c == '\\')
                {
                    backslashes++;
                    continue;
                }
                if (c == '"')
                {
                    sb.Append('\\', backslashes * 2 + 1);
                    sb.Append('"');
                }
                else
                {
                    sb.Append('\\', backslashes);
                    sb.Append(c);
                }
                backslashes = 0;
            }
            sb.Append('\\', backslashes * 2);
            sb.Append('"');
            return sb.ToString();
        }

        /// <summary>
        /// Runs <c>ambar -C dir --json args…</c>. When <paramref name="stdinPaths"/> is given, adds
        /// <c>--paths-from -</c> and writes them one per line (command lines are limited to 32 KB on
        /// Windows). Blocks the calling thread; <paramref name="poll"/> is called about every 50 ms on it
        /// and cancels the run by returning true.
        /// </summary>
        public static AmbarResult Run(string exe, string dir, IList<string> args, IList<string> stdinPaths = null,
            int timeoutMs = 60000, Func<bool> poll = null)
        {
            if (string.IsNullOrEmpty(exe) || !File.Exists(exe))
                return AmbarResult.Fail(NotInstalled, "The ambar program was not found.",
                    "Install Ambar, or set its location in Preferences > Ambar.");

            var all = new List<string>();
            if (!string.IsNullOrEmpty(dir))
            {
                all.Add("-C");
                all.Add(dir);
            }
            all.Add("--json");
            all.AddRange(args);
            if (stdinPaths != null)
            {
                all.Add("--paths-from");
                all.Add("-");
            }

            var psi = new ProcessStartInfo
            {
                FileName = exe,
                Arguments = string.Join(" ", all.ConvertAll(QuoteArg)),
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardInput = true,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                WorkingDirectory = string.IsNullOrEmpty(dir) || !Directory.Exists(dir) ? Environment.CurrentDirectory : dir,
            };
            psi.EnvironmentVariables["NO_COLOR"] = "1";
            foreach (var kv in ExtraEnvironment) psi.EnvironmentVariables[kv.Key] = kv.Value;

            Process p;
            try
            {
                p = Process.Start(psi);
            }
            catch (Exception e) when (e is Win32Exception || e is InvalidOperationException || e is IOException)
            {
                return AmbarResult.Fail(NotInstalled, $"Could not start {exe}: {e.Message}",
                    "Check the path in Preferences > Ambar.");
            }
            if (p == null) return AmbarResult.Fail(NotInstalled, $"Could not start {exe}.");

            using (p)
            {
                var stdout = new MemoryStream();
                var stderr = new MemoryStream();
                var outTask = Task.Run(() => p.StandardOutput.BaseStream.CopyTo(stdout));
                var errTask = Task.Run(() => p.StandardError.BaseStream.CopyTo(stderr));

                try
                {
                    var input = p.StandardInput.BaseStream;
                    if (stdinPaths != null)
                    {
                        var bytes = new UTF8Encoding(false).GetBytes(string.Join("\n", stdinPaths) + "\n");
                        input.Write(bytes, 0, bytes.Length);
                    }
                    input.Flush();
                    p.StandardInput.Close();
                }
                catch (IOException)
                {
                    // The process exited before reading its input; its output says why.
                }

                var watch = Stopwatch.StartNew();
                string stopped = null;
                while (!p.WaitForExit(50))
                {
                    if (poll != null && poll()) stopped = Cancelled;
                    else if (timeoutMs > 0 && watch.ElapsedMilliseconds > timeoutMs) stopped = Timeout;
                    if (stopped != null)
                    {
                        try
                        {
                            p.Kill();
                        }
                        catch (Exception)
                        {
                            // Already gone.
                        }
                        p.WaitForExit(2000);
                        break;
                    }
                }
                if (stopped == null) p.WaitForExit(); // flushes the redirected streams
                Task.WaitAll(new Task[] { outTask, errTask }, 3000);

                var outText = Encoding.UTF8.GetString(stdout.ToArray());
                var errText = Encoding.UTF8.GetString(stderr.ToArray()).Trim();

                if (stopped == Timeout)
                    return new AmbarResult
                    {
                        Error = AmbarError.Local(Timeout, $"ambar did not answer within {timeoutMs / 1000} s.",
                            "The server may be slow or unreachable. Check the Ambar window, or run `ambar doctor`."),
                        Stderr = errText,
                    };
                if (stopped == Cancelled)
                    return new AmbarResult { Error = AmbarError.Local(Cancelled, "Cancelled."), Stderr = errText };

                var result = ParseEnvelope(outText);
                result.ExitCode = p.ExitCode;
                result.Stderr = errText;
                if (!result.Ok && result.Error.Code == BadOutput)
                {
                    var detail = errText.Length > 0 ? errText : outText.Trim();
                    if (detail.Length > 600) detail = detail.Substring(0, 600) + "…";
                    result.Error.Message = $"ambar exited with code {p.ExitCode} without a JSON answer." +
                                           (detail.Length > 0 ? "\n" + detail : "");
                    result.Error.Hint = p.ExitCode == 2
                        ? "This version of ambar does not understand the plugin's command. Update Ambar or the plugin."
                        : "Run the same command in a terminal to see what happens, or run `ambar doctor`.";
                }
                return result;
            }
        }

        /// <summary>Reads the envelope. Tolerates log lines before it: the last line starting with '{' wins.</summary>
        public static AmbarResult ParseEnvelope(string stdout)
        {
            var text = (stdout ?? "").Trim();
            if (!Json.TryParse(text, out var root) || !root.IsObject)
            {
                root = JNode.Null;
                var lines = text.Split('\n');
                for (int i = lines.Length - 1; i >= 0; i--)
                {
                    var l = lines[i].Trim();
                    if (l.StartsWith("{", StringComparison.Ordinal) && Json.TryParse(l, out var n) && n.IsObject)
                    {
                        root = n;
                        break;
                    }
                }
            }
            if (!root.IsObject || !root.Has("ok"))
                return AmbarResult.Fail(BadOutput, "ambar did not print a JSON answer.");
            if (root["ok"].Bool())
                return new AmbarResult { Ok = true, Data = root["data"] };
            var err = root["error"];
            return new AmbarResult
            {
                Ok = false,
                Error = err.IsObject ? AmbarError.From(err) : AmbarError.Local("unknown", "ambar reported an error without details."),
            };
        }

        /// <summary>Starts a long-running command (e.g. <c>ambar ui</c>) without waiting or capturing output.</summary>
        public static bool Launch(string exe, string dir, IList<string> args, out string error)
        {
            error = null;
            if (string.IsNullOrEmpty(exe) || !File.Exists(exe))
            {
                error = "The ambar program was not found. Install Ambar, or set its location in Preferences > Ambar.";
                return false;
            }
            var all = new List<string>();
            if (!string.IsNullOrEmpty(dir))
            {
                all.Add("-C");
                all.Add(dir);
            }
            all.AddRange(args);
            var psi = new ProcessStartInfo
            {
                FileName = exe,
                Arguments = string.Join(" ", all.ConvertAll(QuoteArg)),
                UseShellExecute = false,
                CreateNoWindow = true,
                WorkingDirectory = string.IsNullOrEmpty(dir) || !Directory.Exists(dir) ? Environment.CurrentDirectory : dir,
            };
            foreach (var kv in ExtraEnvironment) psi.EnvironmentVariables[kv.Key] = kv.Value;
            try
            {
                var p = Process.Start(psi);
                p?.Dispose();
                return p != null;
            }
            catch (Exception e) when (e is Win32Exception || e is InvalidOperationException || e is IOException)
            {
                error = $"Could not start {exe}: {e.Message}";
                return false;
            }
        }

        /// <summary>Runs <c>ambar --version</c>; for the settings page.</summary>
        public static string Version(string exe)
        {
            if (string.IsNullOrEmpty(exe) || !File.Exists(exe)) return null;
            try
            {
                var psi = new ProcessStartInfo
                {
                    FileName = exe,
                    Arguments = "--version",
                    UseShellExecute = false,
                    CreateNoWindow = true,
                    RedirectStandardOutput = true,
                    RedirectStandardError = true,
                };
                using (var p = Process.Start(psi))
                {
                    if (p == null) return null;
                    var outTask = p.StandardOutput.ReadToEndAsync();
                    var errTask = p.StandardError.ReadToEndAsync();
                    if (!p.WaitForExit(5000))
                    {
                        try { p.Kill(); } catch (Exception) { /* gone */ }
                        return null;
                    }
                    Task.WaitAll(new Task[] { outTask, errTask }, 1000);
                    var s = outTask.IsCompleted ? outTask.Result.Trim() : "";
                    return s.Length > 0 ? s : null;
                }
            }
            catch (Exception)
            {
                return null;
            }
        }
    }

    /// <summary>Maps between engine paths and workspace paths (relative, '/'-separated).</summary>
    public sealed class PathMap
    {
        /// <summary>Workspace root, absolute, '/' separators, no trailing slash.</summary>
        public readonly string Root;
        /// <summary>The engine project directory, same form. Equal to Root or below it.</summary>
        public readonly string ProjectDir;

        static readonly StringComparison Cmp =
            Path.DirectorySeparatorChar == '\\' ? StringComparison.OrdinalIgnoreCase : StringComparison.Ordinal;

        public PathMap(string root, string projectDir)
        {
            Root = Normalize(root);
            ProjectDir = Normalize(projectDir);
        }

        public static string Normalize(string p)
        {
            if (string.IsNullOrEmpty(p)) return "";
            p = p.Replace('\\', '/');
            // \\?\C:\… from Rust's canonicalize.
            if (p.StartsWith("//?/", StringComparison.Ordinal)) p = p.Substring(4);
            if (p.StartsWith("UNC/", StringComparison.Ordinal)) p = "//" + p.Substring(4);
            while (p.Length > 1 && p.EndsWith("/", StringComparison.Ordinal) && !p.EndsWith(":/", StringComparison.Ordinal)) p = p.Substring(0, p.Length - 1);
            return p;
        }

        /// <summary>Lookup key for a workspace path: the lowercase form, as path_key in DESIGN §4.</summary>
        public static string Key(string wsPath) => (wsPath ?? "").Replace('\\', '/').ToLowerInvariant();

        /// <summary>Walks up from <paramref name="dir"/> to the folder that has .ambar/workspace.json.</summary>
        public static string FindWorkspaceRoot(string dir)
        {
            try
            {
                var d = new DirectoryInfo(dir);
                while (d != null)
                {
                    if (File.Exists(Path.Combine(d.FullName, ".ambar", "workspace.json"))) return Normalize(d.FullName);
                    d = d.Parent;
                }
            }
            catch (Exception e) when (e is IOException || e is UnauthorizedAccessException || e is ArgumentException || e is System.Security.SecurityException)
            {
                // Treat as "not a workspace".
            }
            return null;
        }

        /// <summary>Workspace path of an absolute file path, or null when it is outside the workspace.</summary>
        public string FromAbsolute(string absolute)
        {
            if (string.IsNullOrEmpty(absolute) || Root.Length == 0) return null;
            var a = Normalize(absolute);
            if (a.Length <= Root.Length + 1) return null;
            if (!a.StartsWith(Root, Cmp) || a[Root.Length] != '/') return null;
            var rel = a.Substring(Root.Length + 1);
            if (rel.StartsWith(".ambar/", StringComparison.OrdinalIgnoreCase) || rel.Equals(".ambar", StringComparison.OrdinalIgnoreCase)) return null;
            return rel;
        }

        public string ToAbsolute(string wsPath) => Root + "/" + wsPath;

        /// <summary>Engine path (relative to the project directory), or null when outside it.</summary>
        public string ToProjectRelative(string wsPath)
        {
            var abs = ToAbsolute(wsPath);
            if (abs.Length <= ProjectDir.Length + 1) return null;
            if (!abs.StartsWith(ProjectDir, Cmp) || abs[ProjectDir.Length] != '/') return null;
            return abs.Substring(ProjectDir.Length + 1);
        }

        /// <summary>The .meta partner of an asset path, or the asset of a .meta path.</summary>
        public static string MetaPartner(string path)
        {
            if (path.EndsWith(".meta", StringComparison.OrdinalIgnoreCase)) return path.Substring(0, path.Length - 5);
            return path + ".meta";
        }
    }
}
