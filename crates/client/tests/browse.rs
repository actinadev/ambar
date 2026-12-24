//! `browse`: one folder level, with what is below each folder counted.

mod common;

use ambar_client::{SubmitOpts, Workspace};
use ambar_core::Code;
use ambar_core::model::*;
use common::*;

fn submit(ws: &Workspace, m: &str) {
    ws.submit(m, &[], SubmitOpts::default()).unwrap();
}

fn folder<'a>(v: &'a FolderView, name: &str) -> &'a FolderInfo {
    v.folders.iter().find(|f| f.name == name).unwrap_or_else(|| panic!("no {name} in {:?}", v.folders))
}

fn names(v: &FolderView) -> (Vec<&str>, Vec<&str>) {
    (v.folders.iter().map(|f| f.name.as_str()).collect(), v.files.iter().map(|f| f.path.as_str()).collect())
}

#[test]
fn one_level_at_a_time() {
    let mut server = TestServer::start();
    let (ana, ben) = (server.user("ana", Role::Admin), server.user("ben", Role::Member));
    let (da, db) = (server.folder("a"), server.folder("b"));
    let a = create(&ana, &da, "Game", Engine::Unreal);
    write(&da, "Read me.txt", b"hi");
    write(&da, "Content/Maps/Main.umap", b"12345");
    write(&da, "Content/Maps/Sub/Side.umap", b"123");
    write(&da, "Content/[Old]/x.uasset", b"1");
    write(&da, "Content/Hero.uasset", b"1234567");
    submit(&a, "first");
    let (b, _) = clone(&ben, "Game", &db);

    let root = b.browse(None).unwrap();
    assert_eq!(root.path, "");
    assert_eq!(names(&root), (vec!["Content"], vec![".ambarignore", "Read me.txt"]));
    let all = FolderInfo { name: "Content".into(), files: 4, size: 16, ..Default::default() };
    assert_eq!(folder(&root, "Content"), &all);
    let content = b.browse(Some("Content\\")).unwrap();
    assert_eq!(names(&content), (vec!["[Old]", "Maps"], vec!["Content/Hero.uasset"]));
    assert_eq!((folder(&content, "Maps").files, folder(&content, "Maps").size), (2, 8));
    // Square brackets are a name here, never a pattern; absolute paths work as in every op.
    assert_eq!(names(&b.browse(Some("Content/[Old]")).unwrap()).1, ["Content/[Old]/x.uasset"]);
    assert_eq!(b.browse(Some(&db.join("Content/Maps").to_string_lossy())).unwrap().files.len(), 1);
    assert_eq!(b.browse(Some(&db.to_string_lossy())).unwrap().folders.len(), 1);

    // Ana: a lock, a newer revision, a new file in a new folder.
    a.edit(&["Content/Maps/Sub/Side.umap".into(), "Content/Hero.uasset".into()], false).unwrap();
    write(&da, "Content/Hero.uasset", b"12345678");
    write(&da, "Content/New/n.uasset", b"99");
    a.submit("second", &["Content/Hero.uasset".into(), "Content/New".into()], SubmitOpts::default()).unwrap();
    // Ben: an edit under a lock, an unsubmitted file, a deletion.
    b.edit(&["Content/Maps/Main.umap".into()], false).unwrap();
    write(&db, "Content/Maps/Main.umap", b"123456");
    write(&db, "Content/Maps/Sub/new.txt", b"abc");
    std::fs::remove_file(db.join("Read me.txt")).unwrap();

    let root = b.browse(Some("")).unwrap();
    let c = folder(&root, "Content");
    assert_eq!((c.files, c.changed, c.locked, c.incoming), (5, 2, 2, 2), "{c:?}");
    assert_eq!(root.files.iter().find(|f| f.path == "Read me.txt").unwrap().state, FileState::Deleted);
    let content = b.browse(Some("Content")).unwrap();
    // Content/New exists only on the server so far.
    assert_eq!(folder(&content, "New"), &FolderInfo { name: "New".into(), incoming: 1, ..Default::default() });
    let hero = &content.files[0];
    assert!(hero.head_rev > hero.have_rev && hero.state == FileState::Unchanged, "{hero:?}");
    let new = b.browse(Some("Content/New")).unwrap();
    assert_eq!((new.files[0].state, new.files[0].size, new.files[0].tracked), (FileState::Missing, 2, false));
    let maps = b.browse(Some("Content/Maps")).unwrap();
    assert!(maps.files[0].lock.as_ref().unwrap().mine);
    assert_eq!((folder(&maps, "Sub").locked, folder(&maps, "Sub").changed), (1, 1));

    for (bad, code) in
        [("Nowhere", Code::NotFound), ("Content/Hero.uasset", Code::Invalid), ("../a", Code::Invalid), ("a/../../b", Code::Invalid)]
    {
        assert_eq!(b.browse(Some(bad)).unwrap_err().code, code, "{bad}");
    }
    let outside = da.join("Content");
    assert_eq!(b.browse(Some(&outside.to_string_lossy())).unwrap_err().code, Code::Invalid);

    // Offline: what is known here.
    server.stop();
    let b = Workspace::open_in(&ben, &db, ctx()).unwrap();
    let c = b.browse(None).unwrap();
    let c = folder(&c, "Content");
    assert_eq!((c.files, c.changed, c.locked, c.incoming), (5, 2, 1, 0), "{c:?}");
}

/// `cargo test -p ambar-client --test browse --release -- --ignored --nocapture`
#[test]
#[ignore = "makes 50,000 files"]
fn fifty_thousand_files() {
    let server = TestServer::start();
    let ana = server.user("ana", Role::Admin);
    let dir = server.folder("big");
    let a = create(&ana, &dir, "Big", Engine::Unreal);
    for i in 0..50_000 {
        write(&dir, &format!("Content/D{}/E{}/f{i}.txt", i % 50, i % 500), format!("{i}").as_bytes());
    }
    submit(&a, "all");
    for p in ["", "Content", "Content/D1", "Content/D1/E1"] {
        let start = std::time::Instant::now();
        let v = a.browse(Some(p)).unwrap();
        println!("{p:?}: {} folders, {} files in {:?}", v.folders.len(), v.files.len(), start.elapsed());
    }
    let start = std::time::Instant::now();
    a.status(&[], false).unwrap();
    println!("status: {:?}", start.elapsed());
}
