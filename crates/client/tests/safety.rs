mod common;

use ambar_client::{Ctx, Progress, SubmitOpts, Workspace};
use ambar_core::model::*;
use common::*;
use std::io::{Seek, SeekFrom, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[test]
fn revert_trash_restore() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let dir = srv.folder("a");
    write(&dir, "a.txt", b"synced a\n");
    write(&dir, "Sub/b.txt", b"synced b\n");
    let a = create(&alice, &dir, "P", Engine::Other);
    submit(&a, "init");
    write(&dir, "a.txt", b"my edit\n");
    std::fs::remove_file(dir.join("Sub/b.txt")).unwrap();
    write(&dir, "new.txt", b"brand new\n");
    let r = a.revert(&p(&["a.txt", "Sub", "new.txt"])).unwrap();
    let mut done = r.done.clone();
    done.sort();
    assert_eq!(done, vec!["Sub/b.txt", "a.txt", "new.txt"]);
    assert_eq!(read(&dir, "a.txt"), b"synced a\n");
    assert_eq!(read(&dir, "Sub/b.txt"), b"synced b\n");
    assert!(!exists(&dir, "new.txt"));
    assert!(changes(&a).is_empty());
    let id = r.trash.unwrap();
    let t = a.trash().unwrap();
    assert_eq!(t[0].id, id);
    assert_eq!(t[0].op, "revert");
    let mut files = t[0].files.clone();
    files.sort();
    assert_eq!(files, vec!["a.txt", "new.txt"]);
    // Restore one file: what it replaces goes to a new trash entry.
    let r = a.restore(&id, &p(&["a.txt"])).unwrap();
    assert_eq!(r.done, vec!["a.txt"]);
    assert_eq!(read(&dir, "a.txt"), b"my edit\n");
    assert_eq!(a.trash().unwrap().len(), 2);
    a.restore(&id, &[]).unwrap();
    assert_eq!(read(&dir, "new.txt"), b"brand new\n");
    assert_eq!(a.restore(&id, &p(&["zzz.txt"])).unwrap_err().code, Code::NotFound);
    assert_eq!(a.restore("nope", &[]).unwrap_err().code, Code::NotFound);
}

#[test]
fn rollback_writes_local_changes() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let dir = srv.folder("a");
    write(&dir, "a.txt", b"v1\n");
    let a = create(&alice, &dir, "P", Engine::Other);
    submit(&a, "1");
    write(&dir, "a.txt", b"v2\n");
    write(&dir, "b.txt", b"added in 2\n");
    submit(&a, "2");
    write(&dir, "b.txt", b"local edit\n");
    let r = a.rollback(1, &[]).unwrap();
    let mut done = r.done.clone();
    done.sort();
    assert_eq!(done, vec!["a.txt", "b.txt"]);
    assert_eq!(read(&dir, "a.txt"), b"v1\n");
    assert!(!exists(&dir, "b.txt"));
    assert!(trash_contents(&dir).contains(&b"local edit\n".to_vec()));
    assert_eq!(changes(&a), vec![("a.txt".into(), FileState::Modified), ("b.txt".into(), FileState::Deleted)]);
    let rep = submit(&a, "back to 1");
    assert_eq!(rep.change, 3);
    assert_eq!(a.history(None, None, None).unwrap().len(), 3);
}

#[test]
fn malicious_server_paths_are_never_written() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let dir = srv.folder("victim");
    write(&dir, "ok.txt", b"payload\n");
    let a = create(&alice, &dir, "P", Engine::Other);
    submit(&a, "init");
    let real = a.file_info(&p(&["ok.txt"])).unwrap();
    assert_eq!(real[0].have_rev, 1);
    let id = a.show(1).unwrap().changed.iter().find(|c| c.path == "ok.txt").unwrap().file_id.clone();
    let evil = [
        "../evil.txt",
        "..\\evil.txt",
        "Sub/../../evil.txt",
        "/evil.txt",
        "C:/evil.txt",
        "C:\\evil.txt",
        ".ambar/state.db",
        ".AMBAR/workspace.json",
        "nul.txt",
        "a\u{0}b.txt",
        "Sub//x.txt",
        "",
    ];
    let mut files: Vec<FileHead> =
        evil.iter().map(|e| FileHead { path: e.to_string(), rev: 1, deleted: false, file_id: id.clone(), size: 8 }).collect();
    files.push(FileHead { path: "fine/copy.txt".into(), rev: 1, deleted: false, file_id: id.clone(), size: 8 });
    let before_db = std::fs::metadata(dir.join(".ambar/workspace.json")).unwrap().len();
    let r = a.apply_tree_for_test(files).unwrap();
    assert_eq!(r.skipped.len(), evil.len(), "{r:?}");
    assert!(r.skipped.iter().all(|s| s.code == Code::Invalid));
    assert_eq!(read(&dir, "fine/copy.txt"), b"payload\n");
    let parent = dir.parent().unwrap();
    assert!(!parent.join("evil.txt").exists());
    assert!(!std::path::Path::new("C:/evil.txt").exists() || cfg!(not(windows)));
    assert_eq!(std::fs::metadata(dir.join(".ambar/workspace.json")).unwrap().len(), before_db);
    // A delete of an evil path removes nothing either.
    let r = a
        .apply_tree_for_test(vec![FileHead { path: "../victim/ok.txt".into(), rev: 2, deleted: true, file_id: String::new(), size: 0 }])
        .unwrap();
    assert_eq!(r.skipped.len(), 1);
    assert!(exists(&dir, "ok.txt"));
}

/// Panics at the n-th update of a stage, like a process killed at that point.
struct KillAt {
    stage: &'static str,
    at: u64,
    seen: AtomicU64,
}
impl Progress for KillAt {
    fn update(&self, stage: &str, _done: u64, _total: u64) {
        if stage == self.stage && self.seen.fetch_add(1, Ordering::SeqCst) + 1 == self.at {
            panic!("killed during {stage}");
        }
    }
}

fn killing(home: &ambar_client::Home, root: &std::path::Path, stage: &'static str, at: u64) -> Workspace {
    let ctx = Ctx { agent: None, progress: Arc::new(KillAt { stage, at, seen: AtomicU64::new(0) }) };
    Workspace::open_in(home, root, ctx).unwrap()
}

#[test]
fn interrupted_sync_and_submit_resume() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let bob = srv.user("bob", Role::Member);
    let dir = srv.folder("a");
    for i in 0..20 {
        write(&dir, &format!("f{i:02}.txt"), format!("file {i}\n").as_bytes());
    }
    let a = create(&alice, &dir, "P", Engine::Other);
    submit(&a, "init");
    let (b, _) = clone(&bob, "P", &srv.folder("b"));
    for i in 0..20 {
        write(&dir, &format!("f{i:02}.txt"), format!("file {i} v2\n").as_bytes());
    }
    submit(&a, "v2");
    // Killed after the files of a batch are in place, before they are recorded.
    let broken = killing(&bob, b.root(), "write", 1);
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| broken.sync(&[], None)));
    assert!(r.is_err());
    drop(broken);
    let r = sync(&b);
    assert_eq!(r.synced_to, 2);
    for i in 0..20 {
        assert_eq!(read(b.root(), &format!("f{i:02}.txt")), format!("file {i} v2\n").as_bytes());
    }
    assert!(changes(&b).is_empty());

    // Killed while uploading: the retry sends only the rest.
    let big = noise(80 << 20, 5);
    write(b.root(), "big.bin", &big);
    let broken = killing(&bob, b.root(), "upload", 2);
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| broken.submit("big", &[], SubmitOpts::default())));
    assert!(r.is_err());
    drop(broken);
    let rep = submit(&b, "big");
    assert!(rep.uploaded_bytes < big.len() as u64, "{rep:?}");
    assert_eq!(rep.total_bytes, big.len() as u64);

    // The answer of a submit is lost: state as before the submit. Sync adopts what is already here.
    write(b.root(), "late.txt", b"late\n");
    let db = b.root().join(".ambar");
    let saved: Vec<(std::path::PathBuf, Vec<u8>)> =
        ["state.db", "state.db-wal"].iter().filter_map(|n| std::fs::read(db.join(n)).ok().map(|c| (db.join(n), c))).collect();
    submit(&b, "late");
    let root = b.root().to_path_buf();
    drop(b);
    let _ = std::fs::remove_file(db.join("state.db-shm"));
    let _ = std::fs::remove_file(db.join("state.db-wal"));
    for (path, c) in &saved {
        std::fs::write(path, c).unwrap();
    }
    let b = Workspace::open_in(&bob, &root, ctx()).unwrap();
    assert_eq!(changes(&b), vec![("late.txt".into(), FileState::Added)]);
    let r = sync(&b);
    assert_eq!(r.downloaded_bytes, 0);
    assert!(changes(&b).is_empty());
    assert_eq!(b.history(None, None, None).unwrap()[0].message, "late");
}

#[test]
fn big_file_small_edit_uploads_little() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let bob = srv.user("bob", Role::Member);
    let dir = srv.folder("a");
    let mut data = noise(200 << 20, 77);
    write(&dir, "Content/World.umap", &data);
    let a = create(&alice, &dir, "P", Engine::Unreal);
    let r = submit(&a, "world");
    // Plus the small .ambarignore.
    assert!((data.len() as u64..data.len() as u64 + 4096).contains(&r.uploaded_bytes));
    let (b, rep) = clone(&bob, "P", &srv.folder("b"));
    assert!((data.len() as u64..data.len() as u64 + 4096).contains(&rep.downloaded_bytes));
    // Change a few bytes in the middle, in place.
    a.edit(&p(&["Content/World.umap"]), false).unwrap();
    {
        let mut f = std::fs::OpenOptions::new().write(true).open(dir.join("Content/World.umap")).unwrap();
        f.seek(SeekFrom::Start(100 << 20)).unwrap();
        f.write_all(b"a small edit").unwrap();
    }
    data[(100 << 20)..(100 << 20) + 12].copy_from_slice(b"a small edit");
    let r = submit(&a, "edit");
    assert!(r.uploaded_bytes < 10 << 20, "uploaded {}", r.uploaded_bytes);
    let rep = sync(&b);
    assert!(rep.downloaded_bytes < 10 << 20, "{rep:?}");
    assert!(rep.reused_bytes > 180 << 20, "{rep:?}");
    assert!(read(b.root(), "Content/World.umap") == data);
}

#[test]
fn mass_delete_needs_confirmation() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let dir = srv.folder("a");
    for i in 0..60 {
        write(&dir, &format!("d/{i}.txt"), b"x");
    }
    let a = create(&alice, &dir, "P", Engine::Other);
    submit(&a, "init");
    std::fs::remove_dir_all(dir.join("d")).unwrap();
    let e = a.submit("oops", &[], SubmitOpts::default()).unwrap_err();
    assert_eq!(e.code, Code::MassDelete);
    let r = a.submit("really", &[], SubmitOpts { confirm_mass_delete: true, ..Default::default() }).unwrap();
    assert_eq!(r.files, 60);
}

#[test]
fn unity_meta_mismatch_is_warned() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let dir = srv.folder("a");
    write(&dir, "ProjectSettings/ProjectVersion.txt", b"m_EditorVersion: 6000.0.1f1\n");
    write(&dir, "Assets/Hero.prefab", b"prefab");
    write(&dir, "Assets/Hero.prefab.meta", b"guid: 1");
    write(&dir, "Assets/Lonely.png", &noise(10, 1));
    write(&dir, "Assets/New/Thing.mat", b"mat");
    write(&dir, "Assets/New/Thing.mat.meta", b"guid: 2");
    let a = Workspace::create_in(&alice, &dir, None, None, None, ctx()).unwrap();
    assert_eq!(a.info().project.engine, Engine::Unity);
    assert_eq!(a.info().project.name, "a");
    let st = a.status(&[], false).unwrap();
    let warned: Vec<&str> = st.changes.iter().filter(|f| f.warnings.contains(&Warning::MetaMismatch)).map(|f| f.path.as_str()).collect();
    assert_eq!(warned, vec!["Assets/Lonely.png", "Assets/New/Thing.mat"]);
    let r = submit(&a, "init");
    assert_eq!(r.notes.len(), 2, "{:?}", r.notes);
    assert!(exists(&dir, ".ambarignore"));
}

#[test]
fn tracked_files_stay_tracked_when_ignored_and_case_renames() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let bob = srv.user("bob", Role::Member);
    let dir = srv.folder("a");
    write(&dir, "Notes/todo.txt", b"todo\n");
    write(&dir, "Docs/readme.txt", b"readme\n");
    let a = create(&alice, &dir, "P", Engine::Other);
    submit(&a, "init");
    let mut ig = read(&dir, ".ambarignore");
    ig.extend_from_slice(b"Notes/\n");
    write(&dir, ".ambarignore", &ig);
    write(&dir, "Notes/todo.txt", b"todo 2\n");
    write(&dir, "Notes/untracked.txt", b"never\n");
    let c = changes(&a);
    assert_eq!(c, vec![(".ambarignore".into(), FileState::Modified), ("Notes/todo.txt".into(), FileState::Modified)]);
    let fi = a.file_info(&p(&["Notes/untracked.txt"])).unwrap();
    assert_eq!(fi[0].state, FileState::Ignored);
    submit(&a, "ignore notes");
    // A case-only rename is one edit.
    let (b, _) = clone(&bob, "P", &srv.folder("b"));
    std::fs::rename(dir.join("Docs/readme.txt"), dir.join("Docs/README.txt")).unwrap();
    let c = changes(&a);
    assert_eq!(c, vec![("Docs/README.txt".into(), FileState::Modified)]);
    let r = submit(&a, "case");
    let d = a.show(r.change).unwrap();
    assert_eq!(d.changed.len(), 1);
    assert_eq!(d.changed[0].op, FileOp::Edit);
    sync(&b);
    let names: Vec<String> =
        std::fs::read_dir(b.root().join("Docs")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names, vec!["README.txt"]);
    assert!(changes(&b).is_empty());
}

#[test]
fn export_writes_inside_and_outside() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let dir = srv.folder("a");
    write(&dir, "Content/Hero.uasset", b"v1");
    let a = create(&alice, &dir, "P", Engine::Unreal);
    submit(&a, "1");
    a.edit(&p(&["Content/Hero.uasset"]), false).unwrap();
    write(&dir, "Content/Hero.uasset", b"v2 longer");
    submit(&a, "2");
    // New file inside the workspace.
    assert_eq!(a.export("Content/Hero.uasset", 1, &dir.join("Saved/Hero_v1.uasset")).unwrap(), 2);
    assert_eq!(read(&dir, "Saved/Hero_v1.uasset"), b"v1");
    // Existing file inside: the old bytes go to the trash.
    write(&dir, "Old.uasset", b"precious");
    a.export("Content/Hero.uasset", 2, &dir.join("Old.uasset")).unwrap();
    assert_eq!(read(&dir, "Old.uasset"), b"v2 longer");
    assert!(trash_contents(&dir).contains(&b"precious".to_vec()));
    // Missing parent folders, and a folder as target.
    a.export("Content/Hero.uasset", 1, &dir.join("x/y/z.uasset")).unwrap();
    assert_eq!(read(&dir, "x/y/z.uasset"), b"v1");
    std::fs::create_dir_all(dir.join("Dump")).unwrap();
    a.export("Content/Hero.uasset", 1, &dir.join("Dump")).unwrap();
    assert_eq!(read(&dir, "Dump/Hero.uasset"), b"v1");
    // Outside the workspace, with missing parents.
    let out = srv.folder("outside").join("deep/er/Hero.uasset");
    a.export("Content/Hero.uasset", 2, &out).unwrap();
    assert_eq!(std::fs::read(&out).unwrap(), b"v2 longer");
    // The workspace itself is unaffected: the source file is still clean.
    assert_eq!(a.file_info(&p(&["Content/Hero.uasset"])).unwrap()[0].state, FileState::Unchanged);
    assert_eq!(a.export("Content/Nope.uasset", 1, &out).unwrap_err().code, Code::NotFound);
}

/// Rewrites a file in place (same size, mtime put back) once, at the first update of a stage, then
/// lets more than the racy window pass: like an editor saving within the same mtime tick while
/// Ambar is busy with other files.
struct SameTickRewrite {
    stage: &'static str,
    file: std::path::PathBuf,
    bytes: Vec<u8>,
    done: std::sync::atomic::AtomicBool,
}
impl Progress for SameTickRewrite {
    fn update(&self, stage: &str, done: u64, _total: u64) {
        // "hash" reports 0 before reading anything.
        if stage == self.stage && (stage != "hash" || done > 0) && !self.done.swap(true, Ordering::SeqCst) {
            let m = std::fs::metadata(&self.file).unwrap().modified().unwrap();
            std::fs::write(&self.file, &self.bytes).unwrap();
            std::fs::File::options().write(true).open(&self.file).unwrap().set_modified(m).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(2300));
        }
    }
}

#[test]
fn same_tick_rewrites_stay_detectable() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let dir = srv.folder("a");
    write(&dir, "Config.ini", b"version=1\n");
    let a = create(&alice, &dir, "P", Engine::Other);
    drop(a);
    let hooked = |stage: &'static str, bytes: &[u8]| {
        let p = SameTickRewrite { stage, file: dir.join("Config.ini"), bytes: bytes.to_vec(), done: Default::default() };
        Workspace::open_in(&alice, &dir, Ctx { agent: None, progress: Arc::new(p) }).unwrap()
    };
    // Submit: rewritten after it was read, before the change is recorded.
    let a = hooked("submit", b"version=2\n");
    a.submit("first", &[], SubmitOpts::default()).unwrap();
    drop(a);
    let a = Workspace::open_in(&alice, &dir, ctx()).unwrap();
    assert_eq!(changes(&a), vec![("Config.ini".into(), FileState::Modified)]);
    a.revert(&p(&["Config.ini"])).unwrap();
    assert_eq!(read(&dir, "Config.ini"), b"version=1\n");
    drop(a);
    // Status: the file is re-read (fresh mtime) and found unchanged; rewritten right after the read.
    std::thread::sleep(std::time::Duration::from_millis(2100));
    std::fs::File::options().write(true).open(dir.join("Config.ini")).unwrap().set_modified(std::time::SystemTime::now()).unwrap();
    let a = hooked("hash", b"version=3\n");
    assert!(a.status(&[], false).unwrap().changes.is_empty());
    drop(a);
    let a = Workspace::open_in(&alice, &dir, ctx()).unwrap();
    assert_eq!(changes(&a), vec![("Config.ini".into(), FileState::Modified)]);
    // Sync: rewritten right after it was put in place, before its row is recorded.
    write(&dir, "Config.ini", b"version=4\n");
    a.submit("second", &[], SubmitOpts::default()).unwrap();
    let bob = srv.user("bob", Role::Member);
    let bdir = srv.folder("b");
    let (b, _) = clone(&bob, "P", &bdir);
    write(&dir, "Config.ini", b"version=5\n");
    a.submit("third", &[], SubmitOpts::default()).unwrap();
    drop(b);
    let p = SameTickRewrite { stage: "write", file: bdir.join("Config.ini"), bytes: b"version=6\n".to_vec(), done: Default::default() };
    let b = Workspace::open_in(&bob, &bdir, Ctx { agent: None, progress: Arc::new(p) }).unwrap();
    b.sync(&[], None).unwrap();
    drop(b);
    let b = Workspace::open_in(&bob, &bdir, ctx()).unwrap();
    assert_eq!(read(&bdir, "Config.ini"), b"version=6\n");
    assert_eq!(changes(&b), vec![("Config.ini".into(), FileState::Modified)]);
}
