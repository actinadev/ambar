// Ambar for Unity. MIT licence, see LICENSE.md.
//
// EditMode tests. Run them with the Test Runner after adding "com.ambar.versioncontrol" to "testables"
// in Packages/manifest.json. The end-to-end test needs AMBAR_TEST_EXE (path of an ambar build) and is
// ignored otherwise; it uses its own temporary AMBAR_HOME folders and a private server.

using System;
using System.Collections.Generic;
using System.IO;
using NUnit.Framework;
using UnityEngine;

namespace Ambar.Unity.Tests
{
    public class JsonTests
    {
        [Test]
        public void ParsesTheEnvelopeWithNullsAndNesting()
        {
            var r = AmbarCli.ParseEnvelope(
                "{\"ok\":true,\"data\":{\"changes\":[{\"path\":\"Assets/a.prefab\",\"state\":\"modified\",\"lock\":null,\"warnings\":[\"outdated\"],\"have_rev\":3,\"head_rev\":5}],\"head\":5}}");
            Assert.IsTrue(r.Ok);
            var f = AmbarFile.From(r.Data["changes"][0]);
            Assert.AreEqual("Assets/a.prefab", f.Path);
            Assert.IsNull(f.Lock);
            Assert.IsTrue(f.Outdated);
            Assert.AreEqual(5, r.Data["head"].Long());
            Assert.IsTrue(r.Data["missing"]["deeper"].IsNull);
        }

        [Test]
        public void ParsesErrors()
        {
            var r = AmbarCli.ParseEnvelope("log line\n{\"ok\":false,\"error\":{\"code\":\"locked\",\"message\":\"m\",\"hint\":\"h\",\"paths\":[{\"path\":\"p\",\"code\":\"locked\",\"message\":\"by bob\"}]}}\n");
            Assert.IsFalse(r.Ok);
            Assert.AreEqual("locked", r.Error.Code);
            Assert.AreEqual("h", r.Error.Hint);
            Assert.AreEqual("by bob", r.Error.Paths[0].Message);
        }

        [Test]
        public void StringsAndNumbers()
        {
            var n = Json.Parse("[\"a\\u00e7\\n\\\"\", -12, 1.5e2, true, null, \"\\ud83d\\ude00\"]");
            Assert.AreEqual("aç\n\"", n[0].Str());
            Assert.AreEqual(-12, n[1].Long());
            Assert.AreEqual(150.0, (double)n[2].Value, 1e-9);
            Assert.IsTrue(n[3].Bool());
            Assert.IsTrue(n[4].IsNull);
            Assert.AreEqual("\U0001F600", n[5].Str());
            Assert.Throws<JsonException>(() => Json.Parse("{\"a\":}"));
            Assert.IsFalse(AmbarCli.ParseEnvelope("not json").Ok);
        }
    }

    public class PathTests
    {
        [Test]
        public void MapsBetweenWorkspaceAndProject()
        {
            var m = new PathMap("C:\\Work\\Game", "C:/Work/Game/UnityProject/");
            Assert.AreEqual("UnityProject/Assets/a.png", m.FromAbsolute("c:\\work\\game\\UnityProject\\Assets\\a.png"));
            Assert.IsNull(m.FromAbsolute("C:/Work/Other/a.png"));
            Assert.IsNull(m.FromAbsolute("C:/Work/Game/.ambar/state.db"));
            Assert.AreEqual("Assets/a.png", m.ToProjectRelative("UnityProject/Assets/a.png"));
            Assert.IsNull(m.ToProjectRelative("Docs/readme.md"));
            Assert.AreEqual("a.png.meta", PathMap.MetaPartner("a.png"));
            Assert.AreEqual("a.png", PathMap.MetaPartner("a.png.meta"));
        }

        [Test]
        public void QuotesArgumentsForWindows()
        {
            Assert.AreEqual("plain", AmbarCli.QuoteArg("plain"));
            Assert.AreEqual("\"two words\"", AmbarCli.QuoteArg("two words"));
            Assert.AreEqual("\"say \\\"hi\\\"\"", AmbarCli.QuoteArg("say \"hi\""));
            Assert.AreEqual("\"C:\\a b\\\\\"", AmbarCli.QuoteArg("C:\\a b\\"));
            Assert.AreEqual("\"\"", AmbarCli.QuoteArg(""));
        }
    }

    public class IndexTests
    {
        static StatusReport Sample() => StatusReport.From(Json.Parse(@"{
            ""workspace"": {""root"": ""C:/W"", ""workspace"": ""w1"", ""project"": {""name"": ""g"", ""engine"": ""unity"", ""lock_patterns"": [""*.prefab""]}, ""server"": ""s"", ""user"": ""alice""},
            ""online"": true, ""synced_to"": 4, ""head"": 5,
            ""changes"": [{""path"": ""Assets/New.png"", ""state"": ""added"", ""tracked"": false, ""lockable"": true, ""writable"": true, ""have_rev"": 0, ""head_rev"": 0, ""size"": 1}],
            ""checked_out"": [{""path"": ""Assets/Mine.prefab"", ""state"": ""unchanged"", ""tracked"": true, ""lockable"": true, ""writable"": true, ""have_rev"": 2, ""head_rev"": 2, ""size"": 1,
                               ""lock"": {""user"": ""alice"", ""mine"": true, ""since"": 1}}],
            ""others"": [{""path"": ""Assets/Theirs.prefab"", ""user"": ""bob"", ""workspace"": ""w2"", ""device"": ""PC-2"", ""agent"": ""claude-code"", ""since"": 1766400000}],
            ""incoming"": [{""path"": ""Assets/Old.mat"", ""deleted"": false, ""rev"": 5, ""size"": 9}],
            ""incoming_total"": 1, ""conflicts"": 0, ""notes"": []}"));

        [Test]
        public void BuildsTheIndexAndExplainsLocks()
        {
            var idx = StatusIndex.Build(Sample());
            Assert.AreEqual("added", idx["assets/new.png"].State);
            Assert.IsTrue(idx["assets/mine.prefab"].Mine);
            Assert.IsTrue(idx["assets/theirs.prefab"].LockedByOther);
            Assert.IsTrue(idx["assets/old.mat"].Outdated);
            var why = StatusIndex.NotEditableReason("Assets/Theirs.prefab", idx["assets/theirs.prefab"], true);
            StringAssert.Contains("locked by bob (AI agent claude-code) on PC-2", why);
            StringAssert.Contains("read-only", StatusIndex.NotEditableReason("Assets/X.prefab", null, true));
            Assert.IsNull(StatusIndex.NotEditableReason("Assets/Mine.prefab", idx["assets/mine.prefab"], false));
        }
    }

    public class EndToEndTests
    {
        [Test, Timeout(600000)]
        public void NewAssetSubmitLockAndCheckout()
        {
            var exe = Environment.GetEnvironmentVariable("AMBAR_TEST_EXE");
            if (string.IsNullOrEmpty(exe) || !File.Exists(exe)) Assert.Ignore("Set AMBAR_TEST_EXE to an ambar executable to run this test.");
            var tmp = Path.Combine(Path.GetTempPath(), "ambar-unity-e2e-" + Guid.NewGuid().ToString("N").Substring(0, 8));
            using (var s = new AmbarScenario(exe, tmp, Debug.Log))
                s.Run();
            try
            {
                MakeWritable(tmp);
                Directory.Delete(tmp, true);
            }
            catch (Exception)
            {
                // Temporary files; the OS cleans them eventually.
            }
        }

        static void MakeWritable(string dir)
        {
            foreach (var f in Directory.GetFiles(dir, "*", SearchOption.AllDirectories))
                File.SetAttributes(f, FileAttributes.Normal);
        }
    }
}
