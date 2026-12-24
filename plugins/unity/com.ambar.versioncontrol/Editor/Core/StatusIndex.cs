// Ambar for Unity. MIT licence, see LICENSE.md.
//
// The status report turned into a per-path index, and the editability rule. No Unity dependency.

using System.Collections.Generic;

namespace Ambar.Unity
{
    /// <summary>What the cache knows about one workspace path.</summary>
    public sealed class AmbarEntry
    {
        public string WsPath;
        /// <summary>Present when the file is changed here (or checked out by this workspace).</summary>
        public AmbarFile File;
        public LockView Lock;
        public IncomingFile Incoming;

        public bool LockedByOther => (Lock != null && !Lock.Mine) || (File != null && File.LockedByOther);
        public bool Mine => Lock != null && Lock.Mine;
        public bool Conflict => File != null && File.State == "conflict";
        public bool Outdated => Incoming != null || (File != null && File.Outdated);
        public string State => File?.State ?? "unchanged";
        public bool Changed => File != null && File.State != "unchanged";

        public string Tooltip()
        {
            var lines = new List<string>();
            if (Conflict) lines.Add("Conflict: resolve it in Window > Ambar");
            else if (Changed) lines.Add(char.ToUpperInvariant(State[0]) + State.Substring(1) + " here");
            if (Lock != null) lines.Add((Lock.Mine ? "Checked out by you" : "Locked by " + Describe.Holder(Lock)));
            if (Incoming != null) lines.Add(Incoming.Deleted ? $"Deleted on the server (change {Incoming.Rev})" : $"Newer on the server (change {Incoming.Rev})");
            else if (File != null && File.Outdated) lines.Add("A newer revision exists on the server");
            if (File != null)
                foreach (var w in File.Warnings)
                    if (w != "outdated" && w != "locked_by_other") lines.Add(Describe.Warning(w));
            return string.Join("\n", lines);
        }
    }

    public static class StatusIndex
    {
        /// <summary>One entry per workspace path that is changed, locked by anyone, or newer on the server. Keyed by PathMap.Key.</summary>
        public static Dictionary<string, AmbarEntry> Build(StatusReport s)
        {
            var idx = new Dictionary<string, AmbarEntry>();
            AmbarEntry Get(string ws)
            {
                var k = PathMap.Key(ws);
                if (!idx.TryGetValue(k, out var e)) idx[k] = e = new AmbarEntry { WsPath = ws };
                return e;
            }
            foreach (var f in s.Changes)
            {
                var e = Get(f.Path);
                e.File = f;
                if (f.Lock != null) e.Lock = f.Lock;
            }
            foreach (var f in s.CheckedOut)
            {
                var e = Get(f.Path);
                if (e.File == null) e.File = f;
                e.Lock = f.Lock ?? new LockView { Mine = true, User = s.Workspace.User };
                e.Lock.Mine = true;
            }
            foreach (var l in s.Others)
            {
                var e = Get(l.Path);
                if (e.Lock == null) e.Lock = l.ToView();
            }
            foreach (var i in s.Incoming) Get(i.Path).Incoming = i;
            return idx;
        }

        /// <summary>
        /// Why a file may not be edited now, or null when it may: someone else holds its lock, or it is
        /// read-only on disk (a lockable file that is not checked out).
        /// </summary>
        public static string NotEditableReason(string wsPath, AmbarEntry e, bool readOnlyOnDisk)
        {
            if (e != null && e.LockedByOther)
                return $"{wsPath} is locked by {Describe.Holder(e.Lock ?? new LockView { User = "someone else" })}.";
            if (readOnlyOnDisk)
                return $"{wsPath} is read-only until you check it out.";
            return null;
        }
    }
}
