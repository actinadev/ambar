// Ambar for Unity. MIT licence, see LICENSE.md.
//
// The parts of crates/core/src/model.rs the package reads. Field names follow the JSON exactly; unknown
// fields are ignored and missing ones take defaults, as model.rs promises compatible additions only.

using System;
using System.Collections.Generic;

namespace Ambar.Unity
{
    public sealed class PathProblem
    {
        public string Path = "";
        public string Code = "";
        public string Message = "";

        public static PathProblem From(JNode n) => new PathProblem
        {
            Path = n["path"].Str(),
            Code = n["code"].Str(),
            Message = n["message"].Str(),
        };

        public static List<PathProblem> ListFrom(JNode n)
        {
            var r = new List<PathProblem>();
            foreach (var x in n.Items) r.Add(From(x));
            return r;
        }

        public override string ToString() => string.IsNullOrEmpty(Message) ? Path : $"{Path}: {Message}";
    }

    public sealed class AmbarError
    {
        public string Code = "internal";
        public string Message = "";
        public string Hint;
        public List<PathProblem> Paths = new List<PathProblem>();

        public static AmbarError From(JNode n) => new AmbarError
        {
            Code = n["code"].Str("unknown"),
            Message = n["message"].Str(),
            Hint = n["hint"].StrOrNull(),
            Paths = PathProblem.ListFrom(n["paths"]),
        };

        public static AmbarError Local(string code, string message, string hint = null) =>
            new AmbarError { Code = code, Message = message, Hint = hint };

        /// <summary>Message, hint and up to <paramref name="maxPaths"/> paths, for a dialog.</summary>
        public string Describe(int maxPaths = 8)
        {
            var s = Message;
            if (Paths.Count > 0)
            {
                s += "\n";
                for (int i = 0; i < Paths.Count && i < maxPaths; i++) s += "\n• " + Paths[i];
                if (Paths.Count > maxPaths) s += $"\n… and {Paths.Count - maxPaths} more";
            }
            if (!string.IsNullOrEmpty(Hint)) s += "\n\n" + Hint;
            return s;
        }

        public override string ToString() => $"{Code}: {Message}";
    }

    public sealed class LockView
    {
        public string User = "";
        public bool Mine;
        public string Agent;
        public string Device = "";
        public long Since;

        public static LockView From(JNode n)
        {
            if (!n.IsObject) return null;
            return new LockView
            {
                User = n["user"].Str(),
                Mine = n["mine"].Bool(),
                Agent = n["agent"].StrOrNull(),
                Device = n["device"].Str(),
                Since = n["since"].Long(),
            };
        }
    }

    public sealed class LockInfo
    {
        public string Path = "";
        public string User = "";
        public string Workspace = "";
        public string Device = "";
        public string Agent;
        public long Since;

        public static LockInfo From(JNode n) => new LockInfo
        {
            Path = n["path"].Str(),
            User = n["user"].Str(),
            Workspace = n["workspace"].Str(),
            Device = n["device"].Str(),
            Agent = n["agent"].StrOrNull(),
            Since = n["since"].Long(),
        };

        public LockView ToView() => new LockView { User = User, Mine = false, Agent = Agent, Device = Device, Since = Since };
    }

    public sealed class AmbarFile
    {
        public string Path = "";
        /// <summary>unchanged, added, modified, deleted, moved, conflict, ignored, missing.</summary>
        public string State = "unchanged";
        public bool Tracked;
        public bool Lockable;
        public bool Writable;
        public long HaveRev;
        public long HeadRev;
        public bool HeadDeleted;
        public long Size;
        public LockView Lock;
        public string MovedFrom;
        /// <summary>not_checked_out, locked_by_other, outdated, meta_mismatch.</summary>
        public List<string> Warnings = new List<string>();

        public static AmbarFile From(JNode n) => new AmbarFile
        {
            Path = n["path"].Str(),
            State = n["state"].Str("unchanged"),
            Tracked = n["tracked"].Bool(),
            Lockable = n["lockable"].Bool(),
            Writable = n["writable"].Bool(true),
            HaveRev = n["have_rev"].Long(),
            HeadRev = n["head_rev"].Long(),
            HeadDeleted = n["head_deleted"].Bool(),
            Size = n["size"].Long(),
            Lock = LockView.From(n["lock"]),
            MovedFrom = n["moved_from"].StrOrNull(),
            Warnings = n["warnings"].StrList(),
        };

        public static List<AmbarFile> ListFrom(JNode n)
        {
            var r = new List<AmbarFile>();
            foreach (var x in n.Items) r.Add(From(x));
            return r;
        }

        public bool Outdated => Warnings.Contains("outdated") || (HeadRev > 0 && HaveRev > 0 && HeadRev > HaveRev);
        public bool LockedByOther => (Lock != null && !Lock.Mine) || Warnings.Contains("locked_by_other");
        public bool CheckedOutByMe => Lock != null && Lock.Mine;
    }

    public sealed class IncomingFile
    {
        public string Path = "";
        public bool Deleted;
        public long Rev;
        public long Size;

        public static IncomingFile From(JNode n) => new IncomingFile
        {
            Path = n["path"].Str(),
            Deleted = n["deleted"].Bool(),
            Rev = n["rev"].Long(),
            Size = n["size"].Long(),
        };
    }

    public sealed class WorkspaceInfo
    {
        public string Root = "";
        public string Workspace = "";
        public string ProjectName = "";
        public string Engine = "";
        public List<string> LockPatterns = new List<string>();
        public string Server = "";
        public string User = "";

        public static WorkspaceInfo From(JNode n) => new WorkspaceInfo
        {
            Root = n["root"].Str(),
            Workspace = n["workspace"].Str(),
            ProjectName = n["project"]["name"].Str(),
            Engine = n["project"]["engine"].Str(),
            LockPatterns = n["project"]["lock_patterns"].StrList(),
            Server = n["server"].Str(),
            User = n["user"].Str(),
        };
    }

    public sealed class StatusReport
    {
        public WorkspaceInfo Workspace = new WorkspaceInfo();
        public bool Online;
        public long SyncedTo;
        public long Head;
        public List<AmbarFile> Changes = new List<AmbarFile>();
        public List<AmbarFile> CheckedOut = new List<AmbarFile>();
        public List<LockInfo> Others = new List<LockInfo>();
        public List<IncomingFile> Incoming = new List<IncomingFile>();
        public long IncomingTotal;
        public long Conflicts;
        public List<string> Notes = new List<string>();

        public static StatusReport From(JNode n)
        {
            var r = new StatusReport
            {
                Workspace = WorkspaceInfo.From(n["workspace"]),
                Online = n["online"].Bool(),
                SyncedTo = n["synced_to"].Long(),
                Head = n["head"].Long(),
                Changes = AmbarFile.ListFrom(n["changes"]),
                CheckedOut = AmbarFile.ListFrom(n["checked_out"]),
                IncomingTotal = n["incoming_total"].Long(),
                Conflicts = n["conflicts"].Long(),
                Notes = n["notes"].StrList(),
            };
            foreach (var x in n["others"].Items) r.Others.Add(LockInfo.From(x));
            foreach (var x in n["incoming"].Items) r.Incoming.Add(IncomingFile.From(x));
            return r;
        }
    }

    public sealed class EditReport
    {
        public List<string> Done = new List<string>();
        public List<PathProblem> Denied = new List<PathProblem>();
        public List<string> Synced = new List<string>();

        public static EditReport From(JNode n) => new EditReport
        {
            Done = n["done"].StrList(),
            Denied = PathProblem.ListFrom(n["denied"]),
            Synced = n["synced"].StrList(),
        };
    }

    public sealed class SyncReport
    {
        public long SyncedTo;
        public long Updated;
        public long Deleted;
        public List<string> Merged = new List<string>();
        public List<string> Conflicts = new List<string>();
        public List<PathProblem> Skipped = new List<PathProblem>();
        public long DownloadedBytes;
        public long ReusedBytes;

        public static SyncReport From(JNode n) => new SyncReport
        {
            SyncedTo = n["synced_to"].Long(),
            Updated = n["updated"].Long(),
            Deleted = n["deleted"].Long(),
            Merged = n["merged"].StrList(),
            Conflicts = n["conflicts"].StrList(),
            Skipped = PathProblem.ListFrom(n["skipped"]),
            DownloadedBytes = n["downloaded_bytes"].Long(),
            ReusedBytes = n["reused_bytes"].Long(),
        };
    }

    public sealed class SubmitReport
    {
        public long Change;
        public long Files;
        public long UploadedBytes;
        public long TotalBytes;

        public static SubmitReport From(JNode n) => new SubmitReport
        {
            Change = n["change"].Long(),
            Files = n["files"].Long(),
            UploadedBytes = n["uploaded_bytes"].Long(),
            TotalBytes = n["total_bytes"].Long(),
        };
    }

    public sealed class RevertReport
    {
        public List<string> Done = new List<string>();
        public List<PathProblem> Skipped = new List<PathProblem>();
        public string Trash;

        public static RevertReport From(JNode n) => new RevertReport
        {
            Done = n["done"].StrList(),
            Skipped = PathProblem.ListFrom(n["skipped"]),
            Trash = n["trash"].StrOrNull(),
        };
    }

    public sealed class ChangeInfo
    {
        public long Change;
        public string User = "";
        public string Agent;
        public string Message = "";
        public long Time;
        public long Files;

        public static ChangeInfo From(JNode n) => new ChangeInfo
        {
            Change = n["change"].Long(),
            User = n["user"].Str(),
            Agent = n["agent"].StrOrNull(),
            Message = n["message"].Str(),
            Time = n["time"].Long(),
            Files = n["files"].Long(),
        };

        public static List<ChangeInfo> ListFrom(JNode n)
        {
            var r = new List<ChangeInfo>();
            foreach (var x in n.Items) r.Add(From(x));
            return r;
        }
    }

    public static class Describe
    {
        /// <summary>Unix seconds (or milliseconds, tolerated) to local time.</summary>
        public static string Time(long t)
        {
            if (t <= 0) return "";
            if (t > 100_000_000_000L) t /= 1000;
            try
            {
                return DateTimeOffset.FromUnixTimeSeconds(t).ToLocalTime().ToString("yyyy-MM-dd HH:mm");
            }
            catch (ArgumentOutOfRangeException)
            {
                return "";
            }
        }

        /// <summary>"Ayşe (AI agent claude-code) on PC-7 since 2026-12-23 10:30"</summary>
        public static string Holder(LockView l)
        {
            if (l == null) return "";
            var s = l.Mine ? "you" : (string.IsNullOrEmpty(l.User) ? "someone" : l.User);
            if (!string.IsNullOrEmpty(l.Agent)) s += $" (AI agent {l.Agent})";
            if (!string.IsNullOrEmpty(l.Device)) s += $" on {l.Device}";
            var t = Time(l.Since);
            if (t.Length > 0) s += $" since {t}";
            return s;
        }

        public static string Bytes(long b)
        {
            if (b < 1024) return b + " B";
            double v = b;
            string[] units = { "KiB", "MiB", "GiB", "TiB" };
            int u = -1;
            while (v >= 1024 && u < units.Length - 1)
            {
                v /= 1024;
                u++;
            }
            return v.ToString(v < 10 ? "0.0" : "0", System.Globalization.CultureInfo.InvariantCulture) + " " + units[u];
        }

        public static string Warning(string w)
        {
            switch (w)
            {
                case "not_checked_out": return "Changed without a checkout; nobody holds the lock";
                case "locked_by_other": return "Someone else holds the lock: this cannot be submitted";
                case "outdated": return "A newer revision exists on the server";
                case "meta_mismatch": return "The asset and its .meta are not changed together";
                default: return w.Replace('_', ' ');
            }
        }
    }
}
