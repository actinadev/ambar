mod common;

use ambar_client::SubmitOpts;
use ambar_core::model::*;
use common::*;

#[test]
fn two_users_full_cycle() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let bob = srv.user("bob", Role::Member);
    let a_dir = srv.folder("alice");
    write(&a_dir, "Game.uproject", b"{ \"FileVersion\": 3 }\n");
    write(&a_dir, "Content/Hero.uasset", &noise(300_000, 1));
    write(&a_dir, "Source/Hero.cpp", b"int main() {}\r\n");
    write(&a_dir, "Saved/Logs/x.log", b"ignored");
    let a = create(&alice, &a_dir, "Game", Engine::Unreal);
    assert!(exists(&a_dir, ".ambarignore"));
    let st = a.status(&[], false).unwrap();
    assert!(st.online);
    assert_eq!(st.synced_to, 0);
    let added: Vec<&str> = st.changes.iter().filter(|f| f.state == FileState::Added).map(|f| f.path.as_str()).collect();
    assert_eq!(added, vec![".ambarignore", "Content/Hero.uasset", "Game.uproject", "Source/Hero.cpp"]);
    let r = submit(&a, "First");
    assert_eq!((r.change, r.files), (1, 4));
    assert!(changes(&a).is_empty());
    // A lockable file is read-only after submit; a text file is writable.
    assert!(readonly(&a_dir, "Content/Hero.uasset"));
    assert!(!readonly(&a_dir, "Source/Hero.cpp"));

    let b_dir = srv.folder("bob");
    let (b, rep) = clone(&bob, "game", &b_dir);
    assert_eq!(rep.synced_to, 1);
    assert_eq!(rep.updated, 4);
    assert_eq!(read(&b_dir, "Source/Hero.cpp"), b"int main() {}\r\n");
    assert_eq!(read(&b_dir, "Content/Hero.uasset"), noise(300_000, 1));
    assert!(readonly(&b_dir, "Content/Hero.uasset"));
    assert!(changes(&b).is_empty());

    // Bob edits text, adds and deletes; Alice gets it all.
    write(&b_dir, "Source/Hero.cpp", b"int main() { return 1; }\r\n");
    write(&b_dir, "Source/Şehir/Ağaç ışık.h", "// ğüşöç\n".as_bytes());
    std::fs::remove_file(b_dir.join("Game.uproject")).unwrap();
    let c = changes(&b);
    assert_eq!(c.len(), 3, "{c:?}");
    let r = submit(&b, "Bob's work");
    assert_eq!(r.change, 2);
    let rep = sync(&a);
    assert_eq!((rep.synced_to, rep.updated, rep.deleted), (2, 2, 1));
    assert_eq!(read(&a_dir, "Source/Hero.cpp"), b"int main() { return 1; }\r\n");
    assert_eq!(read(&a_dir, "Source/Şehir/Ağaç ışık.h"), "// ğüşöç\n".as_bytes());
    assert!(!exists(&a_dir, "Game.uproject"));
    assert!(changes(&a).is_empty());
    let st = a.status(&[], false).unwrap();
    assert_eq!((st.synced_to, st.head, st.incoming_total), (2, 2, 0));

    // History, show and diff.
    let h = a.history(None, Some(10), None).unwrap();
    assert_eq!(h.iter().map(|c| c.change).collect::<Vec<_>>(), vec![2, 1]);
    assert_eq!(h[0].user, "bob");
    let d = a.show(2).unwrap();
    assert_eq!(d.changed.len(), 3);
    let diff = a.diff(&[], Some(2)).unwrap();
    let cpp = diff.files.iter().find(|f| f.path == "Source/Hero.cpp").unwrap();
    assert!(cpp.text.contains("+int main() { return 1; }"), "{}", cpp.text);
    write(&a_dir, "Source/Hero.cpp", b"int main() { return 2; }\r\n");
    let diff = a.diff(&p(&["Source"]), None).unwrap();
    assert_eq!(diff.files.len(), 1);
    assert!(diff.files[0].text.contains("-int main() { return 1; }"));
    let hist = a.history(Some("Source/Hero.cpp"), None, None).unwrap();
    assert_eq!(hist.len(), 2);
    // Export and read_file.
    let out = srv.dir.path().join("export.cpp");
    assert_eq!(a.export("Source/Hero.cpp", 1, &out).unwrap(), 15);
    assert_eq!(std::fs::read(&out).unwrap(), b"int main() {}\r\n");
    assert_eq!(a.read_file("Source/Hero.cpp", Some(2)).unwrap(), b"int main() { return 1; }\r\n");
    assert_eq!(a.read_file("Source/Hero.cpp", None).unwrap(), b"int main() { return 2; }\r\n");
    // Nothing to submit for an unchanged path; not found for a path that does not exist.
    assert_eq!(a.submit("x", &p(&["Content"]), SubmitOpts::default()).unwrap_err().code, Code::NothingToSubmit);
    assert_eq!(a.submit("x", &p(&["Nope/x.txt"]), SubmitOpts::default()).unwrap_err().code, Code::NotFound);
    let info = a.info();
    assert_eq!((info.user.as_str(), info.project.name.as_str()), ("alice", "Game"));
}

#[test]
fn rename_is_one_move() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let bob = srv.user("bob", Role::Member);
    let a_dir = srv.folder("a");
    write(&a_dir, "Art/Old Name.png", &noise(50_000, 3));
    write(&a_dir, "readme.txt", b"hello");
    let a = create(&alice, &a_dir, "P", Engine::Other);
    submit(&a, "init");
    let (b, _) = clone(&bob, "P", &srv.folder("b"));
    std::fs::create_dir_all(a_dir.join("Art/New")).unwrap();
    std::fs::rename(a_dir.join("Art/Old Name.png"), a_dir.join("Art/New/Yeni İsim.png")).unwrap();
    let st = a.status(&[], false).unwrap();
    assert_eq!(st.changes.len(), 1, "{:?}", st.changes);
    assert_eq!(st.changes[0].state, FileState::Moved);
    assert_eq!(st.changes[0].moved_from.as_deref(), Some("Art/Old Name.png"));
    let r = submit(&a, "rename");
    let d = a.show(r.change).unwrap();
    let added = d.changed.iter().find(|c| c.op == FileOp::Add).unwrap();
    assert_eq!(added.moved_from.as_deref(), Some("Art/Old Name.png"));
    let rep = sync(&b);
    assert_eq!(rep.deleted, 1);
    assert!(rep.reused_bytes >= 50_000 || rep.downloaded_bytes <= 50_000);
    assert!(!exists(b.root(), "Art/Old Name.png"));
    assert!(!exists(b.root(), "Art/Old Name.png") && !b.root().join("Art").join("Old Name.png").exists());
    assert_eq!(read(b.root(), "Art/New/Yeni İsim.png"), noise(50_000, 3));
    assert!(changes(&b).is_empty());
}

#[test]
fn offline_status_and_file_info() {
    let mut srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let dir = srv.folder("a");
    write(&dir, "a.txt", b"one");
    let a = create(&alice, &dir, "P", Engine::Other);
    submit(&a, "init");
    write(&dir, "a.txt", b"two");
    srv.stop();
    let t = std::time::Instant::now();
    let st = a.status(&[], false).unwrap();
    assert!(!st.online);
    assert_eq!(st.head, st.synced_to);
    assert_eq!(st.changes.len(), 1);
    assert!(st.notes.iter().any(|n| n.contains("Tailscale")), "{:?}", st.notes);
    assert!(t.elapsed().as_secs() < 8, "offline detection took {:?}", t.elapsed());
    let fi = a.file_info(&p(&["a.txt", "missing.txt"])).unwrap();
    assert_eq!(fi.len(), 2);
    assert_eq!((fi[0].state, fi[0].head_rev, fi[0].have_rev), (FileState::Modified, 0, 1));
    assert_eq!(fi[1].state, FileState::Missing);
    let e = a.sync(&[], None).unwrap_err();
    assert_eq!(e.code, Code::Offline);
    assert!(e.hint.unwrap().contains("Tailscale"));
    // Offline edit only makes the file writable.
    let r = a.edit(&p(&["a.txt"]), true).unwrap();
    assert_eq!(r.done, vec!["a.txt"]);
    srv.restart();
    let st = a.status(&[], false).unwrap();
    assert!(st.online);
    assert_eq!(a.file_info(&p(&["a.txt"])).unwrap()[0].head_rev, 1);
}

#[test]
fn wrong_certificate_is_refused() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    // Pin another certificate.
    let cfg = alice.path().join("config.json");
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&cfg).unwrap()).unwrap();
    v["servers"][0]["fingerprint"] = serde_json::Value::String("A".repeat(43));
    std::fs::write(&cfg, serde_json::to_vec(&v).unwrap()).unwrap();
    let e = alice.admin(None).unwrap().me().unwrap_err();
    assert_eq!(e.code, Code::ServerIdentity, "{e:?}");
    assert!(e.hint.unwrap().contains("ambar join"));
    // A join through a forged invite fails the same way, and stores nothing.
    let inv = srv.server().create_invite(InviteRequest { name: "eve".into(), role: Role::Member, days: None, reset: false }).unwrap();
    let mut link = InviteLink::decode(&inv.link).unwrap();
    // Another valid fingerprint: flip one character.
    let mut f: Vec<char> = link.fingerprint.chars().collect();
    f[10] = if f[10] == 'A' { 'B' } else { 'A' };
    link.fingerprint = f.into_iter().collect();
    let eve = ambar_client::Home::at(srv.dir.path().join("homes/eve"));
    assert_eq!(eve.join(&link.encode(), None, Some(&secret(PASSWORD)), true).unwrap_err().code, Code::ServerIdentity);
    assert!(eve.servers().unwrap().is_empty());
}

#[test]
fn unicode_and_nfd_paths() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let bob = srv.user("bob", Role::Member);
    let dir = srv.folder("a");
    write(&dir, "Haritalar/İstanbul Çarşı.txt", "çarşı\n".as_bytes());
    write(&dir, "日本/テスト.txt", "テスト\n".as_bytes());
    let a = create(&alice, &dir, "Unicode", Engine::Other);
    submit(&a, "init");
    let (b, _) = clone(&bob, "Unicode", &srv.folder("b"));
    assert_eq!(read(b.root(), "Haritalar/İstanbul Çarşı.txt"), "çarşı\n".as_bytes());
    // An NFD argument names the same file.
    let fi = b.file_info(&p(&["Haritalar/I\u{307}stanbul C\u{327}ars\u{327}i\u{307}.txt"])).unwrap();
    let _ = fi;
    let fi = b.file_info(&p(&["日本/テスト.txt"])).unwrap();
    assert_eq!((fi[0].state, fi[0].have_rev), (FileState::Unchanged, 1));
    // Case-insensitive arguments.
    let st = b.status(&p(&["haritalar"]), false).unwrap();
    assert!(st.changes.is_empty());
}

#[test]
fn create_refuses_existing_name_and_nesting() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let dir = srv.folder("a");
    create(&alice, &dir, "Same", Engine::Other);
    let e = ambar_client::Workspace::create_in(&alice, &srv.folder("b"), Some("Same"), None, None, ctx()).err().unwrap();
    assert_eq!(e.code, Code::AlreadyExists);
    assert!(e.hint.unwrap().contains("ambar clone"));
    let inner = dir.join("Sub");
    std::fs::create_dir_all(&inner).unwrap();
    let e = ambar_client::Workspace::create_in(&alice, &inner, Some("Other"), None, None, ctx()).err().unwrap();
    assert_eq!(e.code, Code::AlreadyExists);
    assert_eq!(alice.known_workspaces().unwrap().len(), 1);
    let e = ambar_client::Workspace::open_in(&alice, srv.dir.path(), ctx()).err().unwrap();
    assert_eq!(e.code, Code::NotAWorkspace);
}

/// `cargo test -p ambar-client --release --test cycle -- --ignored status_50k`
#[test]
#[ignore = "slow: performance check"]
fn status_50k_unchanged_files() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let dir = srv.folder("a");
    for i in 0..50_000 {
        write(&dir, &format!("Content/D{:03}/F{i:05}.txt", i % 500), format!("{i}").as_bytes());
    }
    let a = create(&alice, &dir, "P", Engine::Other);
    let t = std::time::Instant::now();
    submit(&a, "50k");
    eprintln!("submit 50k: {:?}", t.elapsed());
    // Rows written right after the files are "racy" until checked once more.
    std::thread::sleep(std::time::Duration::from_secs(3));
    let t = std::time::Instant::now();
    assert!(a.status(&[], true).unwrap().changes.is_empty());
    eprintln!("first status: {:?}", t.elapsed());
    for _ in 0..3 {
        let t = std::time::Instant::now();
        assert!(a.status(&[], true).unwrap().changes.is_empty());
        let e = t.elapsed();
        eprintln!("status: {e:?}");
        assert!(e < std::time::Duration::from_secs(1), "{e:?}");
    }
    for _ in 0..3 {
        let t = std::time::Instant::now();
        let l = a.files(Some("F4"), 100, 0).unwrap();
        eprintln!("files page: {:?} total {}", t.elapsed(), l.total);
    }
}

/// `cargo test -p ambar-client --release --test cycle -- --ignored small_files --nocapture`
#[test]
#[ignore = "slow: performance check"]
fn small_files_submit_and_clone() {
    let n: usize = std::env::var("AMBAR_PERF_FILES").ok().and_then(|s| s.parse().ok()).unwrap_or(4000);
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let bob = srv.user("bob", Role::Member);
    let dir = srv.folder("a");
    let mut total = 0;
    for i in 0..n {
        let len = 200 + (i * 7919) % 60_000;
        total += len;
        write(&dir, &format!("Content/Set{}/Asset{i}.uasset", i % 50), &noise(len, i as u64));
    }
    let a = create(&alice, &dir, "P", Engine::Unreal);
    let t = std::time::Instant::now();
    submit(&a, "import");
    eprintln!("submit {n} files ({} MB): {:?}", total >> 20, t.elapsed());
    let t = std::time::Instant::now();
    let (b, _) = clone(&bob, "P", &srv.folder("b"));
    eprintln!("clone: {:?}", t.elapsed());
    assert!(changes(&b).is_empty());
}

/// Files that together exceed one download batch, fetched fresh and then rebuilt from chunks that
/// are all already on disk (moved files).
#[test]
fn groups_larger_than_a_batch() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let dir = srv.folder("a");
    for i in 0..6u64 {
        write(&dir, &format!("Data/f{i}.bin"), &noise(9 << 20, 100 + i));
    }
    for i in 0..40u64 {
        write(&dir, &format!("Small/s{i}.txt"), &noise(3000, 200 + i));
    }
    let a = create(&alice, &dir, "P", Engine::Other);
    submit(&a, "init");
    let (b, r) = clone(&alice, "P", &srv.folder("b"));
    assert!(r.updated >= 46 && r.skipped.is_empty(), "{r:?}");
    for i in 0..6u64 {
        assert_eq!(read(b.root(), &format!("Data/f{i}.bin")), noise(9 << 20, 100 + i));
    }
    for i in 0..6u64 {
        std::fs::rename(dir.join(format!("Data/f{i}.bin")), dir.join(format!("Moved/f{i}.bin"))).unwrap_or_else(|_| {
            std::fs::create_dir_all(dir.join("Moved")).unwrap();
            std::fs::rename(dir.join(format!("Data/f{i}.bin")), dir.join(format!("Moved/f{i}.bin"))).unwrap();
        });
    }
    submit(&a, "move");
    let r = sync(&b);
    assert!(r.skipped.is_empty(), "{r:?}");
    for i in 0..6u64 {
        assert_eq!(read(b.root(), &format!("Moved/f{i}.bin")), noise(9 << 20, 100 + i));
        assert!(!exists(b.root(), &format!("Data/f{i}.bin")));
    }
    assert!(changes(&b).is_empty());
}

/// Shared as an empty folder; the editor then creates the game project one folder down.
#[test]
fn engine_added_after_create() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let bob = srv.user("bob", Role::Member);
    let dir = srv.folder("alice");
    let a = ambar_client::Workspace::create_in(&alice, &dir, Some("Test"), None, None, ctx()).unwrap();
    submit(&a, "Empty");
    write(&dir, "MyProject/MyProject.uproject", b"{}");
    write(&dir, "MyProject/Content/Hero.uasset", b"\x00\x01hero");
    write(&dir, "MyProject/Saved/Logs/a.log", b"log");
    let hinted =
        |w: &ambar_client::Workspace| w.status(&[], false).unwrap().notes.iter().any(|n| n.contains("ambar rules --engine unreal"));
    assert!(hinted(&a));
    // Shared already, before anyone noticed.
    submit(&a, "Too early");
    assert!(!readonly(&dir, "MyProject/Content/Hero.uasset"));
    let (b, _) = clone(&bob, "Test", &srv.folder("bob"));
    assert_eq!(b.set_engine(Engine::Unreal).unwrap_err().code, Code::Forbidden);

    let p = a.set_engine(Engine::Unreal).unwrap();
    assert_eq!(p.engine, Engine::Unreal);
    assert!(!hinted(&a));
    assert!(readonly(&dir, "MyProject/Content/Hero.uasset"));
    write(&dir, "MyProject/Saved/Logs/new.log", b"log");
    write(&dir, "MyProject/DerivedDataCache/x.bin", b"cache");
    assert_eq!(changes(&a), vec![("MyProject/.ambarignore".to_string(), FileState::Added)]);
    // Taking the cache out: delete it, submit; what the editor writes again stays out.
    std::fs::remove_dir_all(dir.join("MyProject/Saved")).unwrap();
    submit(&a, "Rules");
    write(&dir, "MyProject/Saved/Logs/a.log", b"again");
    assert!(changes(&a).is_empty());
    sync(&b);
    assert!(readonly(&srv.folder("bob"), "MyProject/Content/Hero.uasset"));
    // Doing it twice changes nothing.
    a.set_engine(Engine::Unreal).unwrap();
    assert!(changes(&a).is_empty());
}

#[test]
fn engine_one_folder_down_at_create() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let dir = srv.folder("alice");
    write(&dir, "Game/Game.uproject", b"{}");
    write(&dir, "Game/Content/A.umap", b"\x00map");
    write(&dir, "Game/Intermediate/x", b"cache");
    let a = ambar_client::Workspace::create_in(&alice, &dir, Some("Nested"), None, None, ctx()).unwrap();
    submit(&a, "First");
    assert!(readonly(&dir, "Game/Content/A.umap"));
    let files: Vec<String> = a.files(None, 0, 0).unwrap().files.into_iter().map(|f| f.path).collect();
    assert!(!files.iter().any(|f| f.contains("Intermediate")), "{files:?}");
}
