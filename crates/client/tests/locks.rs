mod common;

use ambar_client::{SubmitOpts, Using};
use ambar_core::model::*;
use common::*;

#[test]
fn locks_and_read_only_bits() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let bob = srv.user("bob", Role::Member);
    let dir = srv.folder("a");
    write(&dir, "Content/Door.uasset", &noise(2000, 1));
    write(&dir, "Source/Door.cpp", b"door\n");
    let a = create(&alice, &dir, "Game", Engine::Unreal);
    submit(&a, "init");
    let (b, _) = clone(&bob, "Game", &srv.folder("b"));
    assert!(readonly(b.root(), "Content/Door.uasset"));
    assert!(!readonly(b.root(), "Source/Door.cpp"));

    // Empty paths are refused for edit, unlock, revert, resolve.
    assert_eq!(a.edit(&[], false).unwrap_err().code, Code::Invalid);
    assert_eq!(a.unlock(&[], false).unwrap_err().code, Code::Invalid);
    assert_eq!(a.revert(&[]).unwrap_err().code, Code::Invalid);
    assert_eq!(a.resolve(&[], Using::Mine).unwrap_err().code, Code::Invalid);
    assert_eq!(a.edit(&p(&["Nope.uasset"]), false).unwrap_err().code, Code::NotFound);

    let r = a.edit(&p(&["Content/Door.uasset"]), false).unwrap();
    assert_eq!(r.done, vec!["Content/Door.uasset"]);
    assert!(!readonly(&dir, "Content/Door.uasset"));
    let st = a.status(&[], false).unwrap();
    assert_eq!(st.checked_out.len(), 1);
    assert!(st.checked_out[0].lock.as_ref().unwrap().mine);

    // Bob cannot check it out; if he edits anyway, status warns and submit is refused.
    let r = b.edit(&p(&["Content/Door.uasset"]), false).unwrap();
    assert!(r.done.is_empty());
    assert_eq!(r.denied[0].code, Code::Locked);
    assert!(readonly(b.root(), "Content/Door.uasset"));
    write(b.root(), "Content/Door.uasset", &noise(2000, 2));
    let st = b.status(&[], false).unwrap();
    assert_eq!(st.others.len(), 1);
    assert!(st.changes[0].warnings.contains(&Warning::LockedByOther));
    assert_eq!(b.submit("x", &[], SubmitOpts::default()).unwrap_err().code, Code::Locked);
    // Glob edit of a text file takes a voluntary lock.
    let r = b.edit(&p(&["Source/*.cpp"]), false).unwrap();
    assert_eq!(r.done, vec!["Source/Door.cpp"]);

    // Unlocking a modified file keeps the lock unless forced.
    write(&dir, "Content/Door.uasset", &noise(2000, 3));
    let r = a.unlock(&p(&["Content/Door.uasset"]), false).unwrap();
    assert!(r.done.is_empty());
    assert!(r.denied[0].message.contains("ambar revert"));
    // Submit releases the lock and makes the file read-only again.
    submit(&a, "door");
    assert!(readonly(&dir, "Content/Door.uasset"));
    assert!(a.locks().unwrap().iter().all(|l| l.path != "Content/Door.uasset"));

    // Bob's unsubmitted binary meets Alice's: a conflict; theirs puts his copy in the trash.
    let r = b.sync(&[], None).unwrap();
    assert_eq!(r.conflicts, vec!["Content/Door.uasset"]);
    b.resolve(&p(&["Content/Door.uasset"]), Using::Theirs).unwrap();
    assert_eq!(read(b.root(), "Content/Door.uasset"), noise(2000, 3));
    assert!(readonly(b.root(), "Content/Door.uasset"));
    assert!(trash_contents(b.root()).contains(&noise(2000, 2)));

    // Edit when behind syncs first.
    a.edit(&p(&["Content/Door.uasset"]), false).unwrap();
    write(&dir, "Content/Door.uasset", &noise(2000, 4));
    submit(&a, "again");
    let r = b.edit(&p(&["Content/Door.uasset"]), false).unwrap();
    assert_eq!(r.synced, vec!["Content/Door.uasset"]);
    assert_eq!(r.done, vec!["Content/Door.uasset"]);
    assert_eq!(read(b.root(), "Content/Door.uasset"), noise(2000, 4));
    assert!(!readonly(b.root(), "Content/Door.uasset"));
    // Revert releases it and restores read-only.
    b.revert(&p(&["Content"])).unwrap();
    assert!(readonly(b.root(), "Content/Door.uasset"));
    assert!(b.locks().unwrap().iter().all(|l| l.path != "Content/Door.uasset"));
    // Unlock of an unmodified file.
    b.edit(&p(&["Content/Door.uasset"]), false).unwrap();
    let r = b.unlock(&p(&["Content/Door.uasset"]), false).unwrap();
    assert_eq!(r.done, vec!["Content/Door.uasset"]);
    assert!(readonly(b.root(), "Content/Door.uasset"));
    // Edit of a new local file reserves the name.
    write(b.root(), "Content/New.uasset", b"new");
    let r = b.edit(&p(&["Content/New.uasset"]), false).unwrap();
    assert_eq!(r.done, vec!["Content/New.uasset"]);
    assert_eq!(a.edit(&p(&["Content/Door.uasset"]), false).unwrap().done.len(), 1);
}

#[test]
fn own_lock_from_another_workspace_needs_force() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let bob = srv.user("bob", Role::Member);
    let dir = srv.folder("a");
    write(&dir, "a.png", &noise(100, 1));
    let a = create(&alice, &dir, "P", Engine::Other);
    submit(&a, "init");
    let (laptop, _) = clone(&bob, "P", &srv.folder("laptop"));
    let (desk, _) = clone(&bob, "P", &srv.folder("desk"));
    laptop.edit(&p(&["a.png"]), false).unwrap();
    // Not without force; with force, though Bob is no admin, since the lock is his.
    let r = desk.unlock(&p(&["a.png"]), false).unwrap();
    assert!(r.done.is_empty(), "{r:?}");
    let r = desk.unlock(&p(&["a.png"]), true).unwrap();
    assert_eq!(r.done, vec!["a.png"], "{r:?}");
    assert!(a.locks().unwrap().is_empty());
    // Someone else's lock: forbidden for a non-admin, allowed for an admin.
    a.edit(&p(&["a.png"]), false).unwrap();
    let r = desk.unlock(&p(&["a.png"]), true).unwrap();
    assert!(r.done.is_empty());
    assert_eq!(r.denied[0].code, Code::Forbidden);
    laptop.edit(&p(&["a.png"]), false).unwrap_or_default();
    let (admin_ws, _) = clone(&alice, "P", &srv.folder("a2"));
    let r = admin_ws.unlock(&p(&["a.png"]), true).unwrap();
    assert_eq!(r.done, vec!["a.png"]);
}

#[test]
fn files_listing_pages_and_filters() {
    let mut srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let dir = srv.folder("a");
    for i in 0..30 {
        write(&dir, &format!("Content/Mesh{i:02}.uasset"), &noise(100, i));
    }
    write(&dir, "Docs/Readme.md", b"hi");
    let a = create(&alice, &dir, "P", Engine::Unreal);
    submit(&a, "init");
    a.edit(&p(&["Content/Mesh03.uasset"]), false).unwrap();
    write(&dir, "Content/Mesh04.uasset", b"changed");
    let l = a.files(Some("mesh"), 10, 0).unwrap();
    assert_eq!(l.total, 30);
    assert_eq!(l.files.len(), 10);
    assert_eq!(l.files[3].path, "Content/Mesh03.uasset");
    assert!(l.files[3].lock.as_ref().unwrap().mine);
    assert_eq!(l.files[4].state, FileState::Modified);
    assert_eq!(l.files[0].head_rev, 1);
    let l = a.files(Some("*.md"), 0, 0).unwrap();
    assert_eq!((l.total, l.files[0].path.as_str()), (1, "Docs/Readme.md"));
    let l = a.files(None, 5, 28).unwrap();
    assert_eq!((l.total, l.files.len()), (32, 4));
    srv.stop();
    let l = a.files(Some("MESH0"), 0, 0).unwrap();
    assert_eq!(l.total, 10);
    assert_eq!(l.files[0].head_rev, 0);
    let info = a.info();
    assert_eq!(info.role, Role::Admin);
    assert!(!info.server_id.is_empty());
}

#[cfg(windows)]
#[test]
fn file_in_use_is_skipped_then_retried() {
    use std::os::windows::fs::OpenOptionsExt;
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let bob = srv.user("bob", Role::Member);
    let dir = srv.folder("a");
    write(&dir, "Maps/Main.umap", &noise(5000, 1));
    write(&dir, "other.txt", b"1");
    let a = create(&alice, &dir, "P", Engine::Unreal);
    submit(&a, "init");
    let (b, _) = clone(&bob, "P", &srv.folder("b"));
    a.edit(&p(&["Maps/Main.umap"]), false).unwrap();
    write(&dir, "Maps/Main.umap", &noise(5000, 2));
    write(&dir, "other.txt", b"2");
    submit(&a, "edit");
    // The editor has the map open without delete sharing.
    let handle = std::fs::OpenOptions::new().read(true).share_mode(1).open(b.root().join("Maps/Main.umap")).unwrap();
    let r = b.sync(&[], None).unwrap();
    assert_eq!(r.skipped.len(), 1, "{r:?}");
    assert_eq!(r.skipped[0].code, Code::FileInUse);
    assert_eq!(r.synced_to, 1);
    assert_eq!(read(b.root(), "other.txt"), b"2");
    assert_eq!(read(b.root(), "Maps/Main.umap"), noise(5000, 1));
    assert_eq!(b.file_info(&p(&["Maps/Main.umap"])).unwrap()[0].have_rev, 1);
    drop(handle);
    let r = sync(&b);
    assert_eq!((r.synced_to, r.updated), (2, 1));
    assert_eq!(read(b.root(), "Maps/Main.umap"), noise(5000, 2));
    assert!(readonly(b.root(), "Maps/Main.umap"));
}

#[test]
fn unshelve_checks_out_and_skips_locked() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let bob = srv.user("bob", Role::Member);
    let dir = srv.folder("a");
    write(&dir, "a.png", &noise(100, 1));
    write(&dir, "b.png", &noise(100, 2));
    write(&dir, "c.txt", b"c\n");
    let a = create(&alice, &dir, "P", Engine::Other);
    submit(&a, "init");
    let (b, _) = clone(&bob, "P", &srv.folder("b"));
    write(&dir, "a.png", &noise(100, 3));
    write(&dir, "b.png", &noise(100, 4));
    write(&dir, "c.txt", b"c shelved\n");
    let shelf = a.shelve("wip", &[]).unwrap();
    assert_eq!(shelf.files, 3);
    // Shelving leaves the workspace as it is.
    assert_eq!(changes(&a).len(), 3);
    assert_eq!(a.shelves().unwrap().len(), 1);
    a.edit(&p(&["b.png"]), false).unwrap();
    write(b.root(), "c.txt", b"bob local\n");
    let r = b.unshelve(shelf.id).unwrap();
    let mut done = r.done.clone();
    done.sort();
    assert_eq!(done, vec!["a.png", "c.txt"]);
    assert_eq!(r.skipped.len(), 1);
    assert_eq!(r.skipped[0].path, "b.png");
    assert_eq!(read(b.root(), "a.png"), noise(100, 3));
    assert!(!readonly(b.root(), "a.png"));
    assert_eq!(read(b.root(), "b.png"), noise(100, 2));
    assert_eq!(read(b.root(), "c.txt"), b"c shelved\n");
    assert!(trash_contents(b.root()).contains(&b"bob local\n".to_vec()));
    assert!(b.locks().unwrap().iter().any(|l| l.path == "a.png" && l.user == "bob"));
    assert_eq!(b.shelf_delete(shelf.id).unwrap_err().code, Code::Forbidden);
    a.shelf_delete(shelf.id).unwrap();
    assert!(b.shelves().unwrap().is_empty());
}

/// A revert that cannot replace a file (open elsewhere) keeps its lock.
#[cfg(windows)]
#[test]
fn revert_of_file_in_use_keeps_the_lock() {
    use std::os::windows::fs::OpenOptionsExt;
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let dir = srv.folder("a");
    write(&dir, "Maps/Main.umap", &noise(500, 1));
    let a = create(&alice, &dir, "P", Engine::Unreal);
    submit(&a, "init");
    a.edit(&p(&["Maps/Main.umap"]), false).unwrap();
    write(&dir, "Maps/Main.umap", &noise(500, 2));
    let handle = std::fs::OpenOptions::new().read(true).share_mode(1).open(dir.join("Maps/Main.umap")).unwrap();
    let r = a.revert(&p(&["Maps/Main.umap"])).unwrap();
    assert_eq!(r.skipped.len(), 1, "{r:?}");
    assert_eq!(r.skipped[0].code, Code::FileInUse);
    assert!(a.locks().unwrap().iter().any(|l| l.path == "Maps/Main.umap"));
    assert_eq!(read(&dir, "Maps/Main.umap"), noise(500, 2));
    assert!(!readonly(&dir, "Maps/Main.umap"));
    drop(handle);
    a.revert(&p(&["Maps/Main.umap"])).unwrap();
    assert!(a.locks().unwrap().is_empty());
    assert_eq!(read(&dir, "Maps/Main.umap"), noise(500, 1));
    assert!(trash_contents(&dir).contains(&noise(500, 2)));
}

/// Taking one file back to an old revision must not strand it there: the next sync brings it
/// forward, and edit locks only what is really on disk.
#[test]
fn partial_sync_to_old_revision_then_sync_and_edit() {
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let bob = srv.user("bob", Role::Member);
    let dir = srv.folder("a");
    write(&dir, "Maps/Main.umap", b"map v1");
    write(&dir, "Notes.txt", b"n1");
    let a = create(&alice, &dir, "P", Engine::Unreal);
    submit(&a, "1");
    a.edit(&p(&["Maps/Main.umap"]), false).unwrap();
    write(&dir, "Maps/Main.umap", b"map v2");
    submit(&a, "2");
    write(&dir, "Notes.txt", b"n3");
    submit(&a, "3");
    let (b, _) = clone(&bob, "P", &srv.folder("b"));
    let r = b.sync(&p(&["Maps/Main.umap"]), Some(1)).unwrap();
    assert!(r.skipped.is_empty(), "{r:?}");
    assert_eq!(read(b.root(), "Maps/Main.umap"), b"map v1");
    assert_eq!(b.file_info(&p(&["Maps/Main.umap"])).unwrap()[0].have_rev, 1);
    // Edit brings it to the head first and locks that revision.
    let r = b.edit(&p(&["Maps/Main.umap"]), false).unwrap();
    assert_eq!(r.done, vec!["Maps/Main.umap"], "{r:?}");
    assert_eq!(read(b.root(), "Maps/Main.umap"), b"map v2");
    b.unlock(&p(&["Maps/Main.umap"]), false).unwrap();
    // Back again, then a plain sync.
    b.sync(&p(&["Maps/Main.umap"]), Some(1)).unwrap();
    assert_eq!(read(b.root(), "Maps/Main.umap"), b"map v1");
    let r = sync(&b);
    assert_eq!(r.synced_to, 3);
    assert_eq!(read(b.root(), "Maps/Main.umap"), b"map v2");
    assert_eq!(read(b.root(), "Notes.txt"), b"n3");
    assert!(changes(&b).is_empty());
}

/// A file that cannot even be read (open exclusively) is skipped by sync, not made a conflict.
#[cfg(windows)]
#[test]
fn unreadable_file_is_skipped_not_conflicted() {
    use std::os::windows::fs::OpenOptionsExt;
    let srv = TestServer::start();
    let alice = srv.user("alice", Role::Admin);
    let bob = srv.user("bob", Role::Member);
    let dir = srv.folder("a");
    write(&dir, "Maps/Main.umap", &noise(500, 1));
    let a = create(&alice, &dir, "P", Engine::Unreal);
    submit(&a, "init");
    let (b, _) = clone(&bob, "P", &srv.folder("b"));
    a.edit(&p(&["Maps/Main.umap"]), false).unwrap();
    write(&dir, "Maps/Main.umap", &noise(500, 2));
    submit(&a, "edit");
    // Same bytes, new mtime: Ambar must read it to know it is unchanged.
    let f = b.root().join("Maps/Main.umap");
    fsx_touch(&f);
    let handle = std::fs::OpenOptions::new().read(true).share_mode(0).open(&f).unwrap();
    let r = b.sync(&[], None).unwrap();
    assert!(r.conflicts.is_empty(), "{r:?}");
    assert_eq!(r.skipped.len(), 1, "{r:?}");
    assert_eq!(r.skipped[0].code, Code::FileInUse);
    assert_eq!(r.synced_to, 1);
    drop(handle);
    let r = sync(&b);
    assert_eq!((r.synced_to, r.updated), (2, 1));
    assert_eq!(read(b.root(), "Maps/Main.umap"), noise(500, 2));
}

#[cfg(windows)]
fn fsx_touch(f: &std::path::Path) {
    let ro = readonly(f.parent().unwrap(), f.file_name().unwrap().to_str().unwrap());
    let mut perm = std::fs::metadata(f).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perm.set_readonly(false);
    std::fs::set_permissions(f, perm.clone()).unwrap();
    std::fs::File::options().write(true).open(f).unwrap().set_modified(std::time::SystemTime::now()).unwrap();
    perm.set_readonly(ro);
    std::fs::set_permissions(f, perm).unwrap();
}
