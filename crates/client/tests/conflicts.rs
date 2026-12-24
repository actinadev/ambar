mod common;

use ambar_client::{Using, Workspace};
use ambar_core::model::*;
use common::*;
use std::path::Path;

/// Alice and Bob on one project holding `files`.
fn pair(srv: &TestServer, files: &[(&str, &[u8])]) -> (Workspace, Workspace) {
    let alice = srv.user("alice", Role::Admin);
    let bob = srv.user("bob", Role::Member);
    let dir = srv.folder("a");
    for (p, b) in files {
        write(&dir, p, b);
    }
    let a = create(&alice, &dir, "P", Engine::Other);
    submit(&a, "init");
    let (b, _) = clone(&bob, "P", &srv.folder("b"));
    (a, b)
}

const BASE: &[u8] = b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix\r\n";

fn in_trash(root: &Path, bytes: &[u8]) -> bool {
    trash_contents(root).iter().any(|c| c == bytes)
}

#[test]
fn text_merge_clean_keeps_crlf() {
    let srv = TestServer::start();
    let (a, b) = pair(&srv, &[("doc.txt", BASE)]);
    write(a.root(), "doc.txt", b"ONE\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix\r\n");
    submit(&a, "alice");
    let mine = b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nSIX\r\n";
    write(b.root(), "doc.txt", mine);
    let r = sync(&b);
    assert_eq!(r.merged, vec!["doc.txt"]);
    assert!(r.conflicts.is_empty());
    assert_eq!(read(b.root(), "doc.txt"), b"ONE\r\ntwo\r\nthree\r\nfour\r\nfive\r\nSIX\r\n");
    // My pre-merge bytes are kept, and the file is a modification on the new base.
    assert!(in_trash(b.root(), mine));
    assert_eq!(changes(&b), vec![("doc.txt".to_string(), FileState::Modified)]);
    let fi = &b.file_info(&p(&["doc.txt"])).unwrap()[0];
    assert_eq!((fi.have_rev, fi.head_rev), (2, 2));
    submit(&b, "bob");
    sync(&a);
    assert_eq!(read(a.root(), "doc.txt"), b"ONE\r\ntwo\r\nthree\r\nfour\r\nfive\r\nSIX\r\n");
}

#[test]
fn text_conflict_resolved_each_way() {
    let srv = TestServer::start();
    let files: Vec<(String, Vec<u8>)> = ["m.txt", "t.txt", "g.txt"].iter().map(|n| (n.to_string(), BASE.to_vec())).collect();
    let refs: Vec<(&str, &[u8])> = files.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
    let (a, b) = pair(&srv, &refs);
    let theirs = b"one\r\nTWO-A\r\nthree\r\nfour\r\nfive\r\nsix\r\n".to_vec();
    let mine = b"one\r\nTWO-B\r\nthree\r\nfour\r\nfive\r\nsix\r\n".to_vec();
    for f in ["m.txt", "t.txt", "g.txt"] {
        write(a.root(), f, &theirs);
        write(b.root(), f, &mine);
    }
    submit(&a, "alice");
    let r = b.sync(&[], None).unwrap();
    assert_eq!(r.conflicts.len(), 3);
    let marked = read(b.root(), "m.txt");
    assert!(String::from_utf8_lossy(&marked).contains("<<<<<<<"));
    assert!(marked.windows(2).filter(|w| w == b"\r\n").count() >= marked.iter().filter(|&&c| c == b'\n').count());
    let st = b.status(&[], false).unwrap();
    assert_eq!(st.conflicts, 3);
    assert!(st.changes.iter().all(|f| f.state == FileState::Conflict && f.mergeable));
    // Conflicts block submit.
    assert_eq!(b.submit("x", &[], Default::default()).unwrap_err().code, Code::Conflicts);
    // merged: refused while markers remain.
    let r = b.resolve(&p(&["g.txt"]), Using::Merged).unwrap();
    assert_eq!(r.skipped.len(), 1);
    let merged = b"one\r\nTWO-AB\r\nthree\r\nfour\r\nfive\r\nsix\r\n";
    write(b.root(), "g.txt", merged);
    assert_eq!(b.resolve(&p(&["g.txt"]), Using::Merged).unwrap().done, vec!["g.txt"]);
    // mine: my original bytes come back, the marker file goes to the trash.
    assert_eq!(b.resolve(&p(&["m.txt"]), Using::Mine).unwrap().done, vec!["m.txt"]);
    assert_eq!(read(b.root(), "m.txt"), mine);
    assert!(in_trash(b.root(), &marked));
    // theirs: theirs on disk, mine in the trash.
    let r = b.resolve(&p(&["t.txt"]), Using::Theirs).unwrap();
    assert_eq!(r.done, vec!["t.txt"]);
    assert_eq!(read(b.root(), "t.txt"), theirs);
    assert!(in_trash(b.root(), &mine));
    assert_eq!(b.resolve(&p(&["t.txt"]), Using::Theirs).unwrap_err().code, Code::NotFound);
    assert_eq!(changes(&b), vec![("g.txt".to_string(), FileState::Modified), ("m.txt".to_string(), FileState::Modified)]);
    let rep = submit(&b, "resolved");
    assert_eq!(rep.files, 2);
    sync(&a);
    assert_eq!(read(a.root(), "m.txt"), mine);
    assert_eq!(read(a.root(), "g.txt"), merged);
}

#[test]
fn binary_conflict_keeps_mine() {
    let srv = TestServer::start();
    let (a, b) = pair(&srv, &[("Art/t.png", &noise(1000, 1))]);
    write(a.root(), "Art/t.png", &noise(1000, 2));
    submit(&a, "alice");
    write(b.root(), "Art/t.png", &noise(1000, 3));
    let r = b.sync(&[], None).unwrap();
    assert_eq!(r.conflicts, vec!["Art/t.png"]);
    assert_eq!(read(b.root(), "Art/t.png"), noise(1000, 3));
    let fi = &b.status(&[], false).unwrap().changes[0];
    assert!(!fi.mergeable);
    b.resolve(&p(&["Art/t.png"]), Using::Theirs).unwrap();
    assert_eq!(read(b.root(), "Art/t.png"), noise(1000, 2));
    assert!(in_trash(b.root(), &noise(1000, 3)));
    assert!(changes(&b).is_empty());
}

#[test]
fn delete_and_modify_conflict_both_ways() {
    let srv = TestServer::start();
    let (a, b) = pair(&srv, &[("x.txt", b"x\n"), ("y.txt", b"y\n")]);
    // Deleted upstream, modified here.
    std::fs::remove_file(a.root().join("x.txt")).unwrap();
    // Modified upstream, deleted here.
    write(a.root(), "y.txt", b"y2\n");
    submit(&a, "alice");
    write(b.root(), "x.txt", b"x mine\n");
    std::fs::remove_file(b.root().join("y.txt")).unwrap();
    let r = b.sync(&[], None).unwrap();
    let mut c = r.conflicts.clone();
    c.sort();
    assert_eq!(c, vec!["x.txt", "y.txt"]);
    assert_eq!(read(b.root(), "x.txt"), b"x mine\n");
    assert!(!exists(b.root(), "y.txt"));
    // Keep my edit of x (it becomes an add); take their y.
    b.resolve(&p(&["x.txt"]), Using::Mine).unwrap();
    b.resolve(&p(&["y.txt"]), Using::Theirs).unwrap();
    assert_eq!(read(b.root(), "y.txt"), b"y2\n");
    assert_eq!(changes(&b), vec![("x.txt".to_string(), FileState::Added)]);
    submit(&b, "bob");
    sync(&a);
    assert_eq!(read(a.root(), "x.txt"), b"x mine\n");
}

#[test]
fn untracked_collisions() {
    let srv = TestServer::start();
    let (a, b) = pair(&srv, &[("keep.txt", b"k")]);
    write(a.root(), "same.txt", b"same\n");
    write(a.root(), "text.txt", b"theirs\n");
    write(a.root(), "img.png", &noise(500, 9));
    submit(&a, "alice");
    // Bob created the same names without syncing.
    write(b.root(), "same.txt", b"same\n");
    write(b.root(), "text.txt", b"mine\n");
    write(b.root(), "img.png", &noise(500, 10));
    let r = b.sync(&[], None).unwrap();
    let mut c = r.conflicts.clone();
    c.sort();
    assert_eq!(c, vec!["img.png", "text.txt"]);
    // Identical: adopted without download.
    assert!(r.downloaded_bytes < 100, "{r:?}");
    assert_eq!(read(b.root(), "img.png"), noise(500, 10));
    let t = String::from_utf8(read(b.root(), "text.txt")).unwrap();
    assert!(t.contains("mine") && t.contains("theirs") && t.contains("<<<<<<<"), "{t}");
    b.resolve(&p(&["img.png"]), Using::Mine).unwrap();
    b.resolve(&p(&["text.txt"]), Using::Mine).unwrap();
    assert_eq!(read(b.root(), "text.txt"), b"mine\n");
    assert_eq!(changes(&b), vec![("img.png".to_string(), FileState::Modified), ("text.txt".to_string(), FileState::Modified)]);
    let fi = b.file_info(&p(&["same.txt"])).unwrap();
    assert_eq!((fi[0].state, fi[0].have_rev), (FileState::Unchanged, 2));
}

#[test]
fn clone_into_folder_with_files() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let bob = srv.user("bob", Role::Member);
    let dir = srv.folder("a");
    write(&dir, "a.txt", b"a\n");
    write(&dir, "b.png", &noise(4000, 1));
    let a = create(&alice, &dir, "P", Engine::Other);
    submit(&a, "init");
    let bdir = srv.folder("b");
    write(&bdir, "a.txt", b"a\n");
    write(&bdir, "b.png", &noise(4000, 2));
    write(&bdir, "extra.txt", b"local only\n");
    let (b, r) = clone(&bob, "P", &bdir);
    assert_eq!(r.conflicts, vec!["b.png"]);
    assert_eq!(read(&bdir, "b.png"), noise(4000, 2));
    let c = changes(&b);
    assert_eq!(c, vec![("b.png".into(), FileState::Conflict), ("extra.txt".into(), FileState::Added)]);
}

/// A modified file whose hash came from the cache must still count as modified: upstream changes
/// make a conflict or merge, never a silent overwrite or delete.
#[test]
fn cached_hash_still_means_modified() {
    let srv = TestServer::start();
    let (a, b) = pair(&srv, &[("del.txt", b"same size A\n"), ("bin.png", &noise(64, 1))]);
    std::fs::remove_file(a.root().join("del.txt")).unwrap();
    write(a.root(), "bin.png", &noise(64, 2));
    submit(&a, "alice");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
    for (f, bytes) in [("del.txt", b"same size B\n".to_vec()), ("bin.png", noise(64, 3))] {
        write(b.root(), f, &bytes);
        std::fs::File::options().write(true).open(b.root().join(f)).unwrap().set_modified(old).unwrap();
    }
    // First status hashes and caches; the second is served from the cache.
    for _ in 0..2 {
        let c = changes(&b);
        assert_eq!(c, vec![("bin.png".into(), FileState::Modified), ("del.txt".into(), FileState::Modified)]);
    }
    let r = b.sync(&[], None).unwrap();
    let mut c = r.conflicts.clone();
    c.sort();
    assert_eq!(c, vec!["bin.png", "del.txt"]);
    assert_eq!(read(b.root(), "del.txt"), b"same size B\n");
    assert_eq!(read(b.root(), "bin.png"), noise(64, 3));
}

/// A case-only rename of a clean file is one edit, whether submitted by path or as a whole.
#[test]
fn case_only_rename_of_clean_file() {
    let srv = TestServer::start();
    let (a, b) = pair(&srv, &[("Content/Foo.uasset", &noise(300, 1)), ("Content/Bar.uasset", &noise(300, 2))]);
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
    for f in ["Foo", "Bar"] {
        let p = a.root().join(format!("Content/{f}.uasset"));
        std::fs::File::options().write(true).open(&p).unwrap().set_modified(old).unwrap();
    }
    // Clean rows, trusted by size and mtime.
    assert!(changes(&a).is_empty());
    assert!(changes(&a).is_empty());
    std::fs::rename(a.root().join("Content/Foo.uasset"), a.root().join("Content/foo.uasset")).unwrap();
    std::fs::rename(a.root().join("Content/Bar.uasset"), a.root().join("Content/bar.uasset")).unwrap();
    let fi = a.file_info(&p(&["Content/foo.uasset"])).unwrap();
    assert_eq!((fi[0].path.as_str(), fi[0].state), ("Content/foo.uasset", FileState::Modified));
    // By path.
    let r = a.submit("lower foo", &p(&["Content/foo.uasset"]), Default::default()).unwrap();
    let d = a.show(r.change).unwrap();
    assert_eq!(d.changed.iter().map(|c| (c.path.as_str(), c.op)).collect::<Vec<_>>(), vec![("Content/foo.uasset", FileOp::Edit)]);
    // As a whole.
    let r = a.submit("lower bar", &[], Default::default()).unwrap();
    let d = a.show(r.change).unwrap();
    assert_eq!(d.changed.iter().map(|c| (c.path.as_str(), c.op)).collect::<Vec<_>>(), vec![("Content/bar.uasset", FileOp::Edit)]);
    assert!(changes(&a).is_empty());
    sync(&b);
    let mut names: Vec<String> =
        std::fs::read_dir(b.root().join("Content")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names, vec!["bar.uasset", "foo.uasset"]);
    assert_eq!(read(b.root(), "Content/foo.uasset"), noise(300, 1));
}

/// A text conflict whose file cannot be replaced (open elsewhere) leaves no half-recorded conflict:
/// skipped now, a proper conflict on the next sync.
#[cfg(windows)]
#[test]
fn text_conflict_on_file_in_use_is_retried_whole() {
    use std::os::windows::fs::OpenOptionsExt;
    let srv = TestServer::start();
    let (a, b) = pair(&srv, &[("notes.txt", b"one\ntwo\nthree\n")]);
    write(a.root(), "notes.txt", b"one\nTWO (alice)\nthree\n");
    submit(&a, "alice");
    write(b.root(), "notes.txt", b"one\nTWO (bob)\nthree\n");
    let h = std::fs::OpenOptions::new().read(true).share_mode(1).open(b.root().join("notes.txt")).unwrap();
    let r = b.sync(&[], None).unwrap();
    assert!(r.conflicts.is_empty(), "{r:?}");
    assert_eq!(r.skipped.iter().map(|p| (p.path.as_str(), p.code)).collect::<Vec<_>>(), vec![("notes.txt", Code::FileInUse)]);
    assert_eq!(changes(&b), vec![("notes.txt".into(), FileState::Modified)]);
    assert_eq!(read(b.root(), "notes.txt"), b"one\nTWO (bob)\nthree\n");
    let saved = std::fs::read_dir(b.root().join(".ambar/conflicts")).map(|d| d.count()).unwrap_or(0);
    assert_eq!(saved, 0);
    drop(h);
    let r = b.sync(&[], None).unwrap();
    assert_eq!(r.conflicts, vec!["notes.txt"]);
    assert!(String::from_utf8(read(b.root(), "notes.txt")).unwrap().contains("<<<<<<<"));
    b.resolve(&["notes.txt".into()], Using::Mine).unwrap();
    assert_eq!(read(b.root(), "notes.txt"), b"one\nTWO (bob)\nthree\n");
    submit(&b, "bob");
}
