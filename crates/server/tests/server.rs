mod common;

use ambar_core::chunk;
use ambar_core::model::*;
use ambar_server::{Server, maintenance};
use common::*;
use std::collections::BTreeSet;

// ───────────────────────────── users ─────────────────────────────

#[test]
fn join_roles_revoke_and_takeover() {
    let h = Harness::new();
    // The very first user comes from a local invite on a fresh server.
    let boss = h.join("Boss", Role::Admin);
    let me: UserInfo = boss.get("/v1/me").unwrap();
    assert_eq!((me.name.as_str(), me.role), ("Boss", Role::Admin));
    let anon = h.client(None);
    let info: ServerInfo = anon.get("/v1/info").unwrap();
    assert_eq!(info.protocol, PROTOCOL_VERSION);
    assert_eq!(anon.get::<UserInfo>("/v1/me").unwrap_err().code, Code::Unauthorized);
    assert_eq!(boss.with_token(Some("nonsense")).get::<UserInfo>("/v1/me").unwrap_err().code, Code::Unauthorized);

    // An invite for Ali cannot take over Boss by passing a name, and is not used up by trying.
    let inv: InviteReply =
        boss.post("/v1/invites", &InviteRequest { name: "Ali".into(), role: Role::Member, days: None, reset: false }).unwrap();
    let e = anon.post::<_, JoinReply>("/v1/join", &join_req(&inv.code, Some("boss"))).unwrap_err();
    assert_eq!(e.code, Code::AlreadyExists);
    let ali1: JoinReply = anon.post("/v1/join", &join_req(&inv.code, None)).unwrap();
    assert_eq!((ali1.user.name.as_str(), ali1.user.role), ("Ali", Role::Member));
    // Single use.
    assert_eq!(anon.post::<_, JoinReply>("/v1/join", &join_req(&inv.code, None)).unwrap_err().code, Code::Unauthorized);

    // An invite made out to exactly that name (any case) and role adds a device.
    let inv = h.server().create_invite(InviteRequest { name: "ali".into(), role: Role::Member, days: Some(1), reset: false }).unwrap();
    let ali2: JoinReply = anon.post("/v1/join", &join_req(&inv.code, None)).unwrap();
    assert_eq!((ali2.user.name.as_str(), ali2.user.role), ("Ali", Role::Member));
    let ali = h.client(Some(&ali1.token));
    let ali_laptop = h.client(Some(&ali2.token));

    // Roles.
    let vera = h.join("Vera", Role::Viewer);
    let create = CreateProject { name: "Game".into(), engine: Engine::Godot, lock_patterns: vec![] };
    assert_eq!(vera.post::<_, ProjectInfo>("/v1/projects", &create).unwrap_err().code, Code::Forbidden);
    let p: ProjectInfo = ali.post("/v1/projects", &create).unwrap();
    assert_eq!(ali.post::<_, ProjectInfo>("/v1/projects", &create).unwrap_err().code, Code::AlreadyExists);
    assert_eq!(vera.get::<Vec<ProjectInfo>>("/v1/projects").unwrap().len(), 1);
    let (_, frames) = frames(b"hello");
    assert_eq!(vera.post_raw(&format!("/v1/projects/{}/chunks", p.id), frames).unwrap_err().code, Code::Forbidden);
    assert_eq!(vera.get::<Vec<UserInfo>>("/v1/users").unwrap().len(), 3);
    let patch = UpdateProject { name: None, engine: None, lock_patterns: Some(vec!["*.png".into()]) };
    assert_eq!(ali.patch::<_, ProjectInfo>(&format!("/v1/projects/{}", p.id), &patch).unwrap_err().code, Code::Forbidden);
    let updated: ProjectInfo = boss.patch(&format!("/v1/projects/{}", p.id), &patch).unwrap();
    assert_eq!(updated.lock_patterns, vec!["*.png".to_string()]);
    let bad = InviteRequest { name: "a/b".into(), role: Role::Member, days: None, reset: false };
    assert_eq!(boss.post::<_, InviteReply>("/v1/invites", &bad).unwrap_err().code, Code::Invalid);
    let long = InviteRequest { name: "x".repeat(33), role: Role::Member, days: None, reset: false };
    assert_eq!(boss.post::<_, InviteReply>("/v1/invites", &long).unwrap_err().code, Code::Invalid);

    // Revoke: tokens of every device die, locks go, the account is disabled.
    assert_eq!(ali.lock(p.id, "ws-ali", "Art/hero.png", 0).granted.len(), 1);
    let lv = ali.poll(p.id).lock_version;
    assert_eq!(boss.post::<_, serde_json::Value>("/v1/users/Boss/revoke", &()).unwrap_err().code, Code::Invalid);
    let _: serde_json::Value = boss.post("/v1/users/ALI/revoke", &()).unwrap();
    for c in [&ali, &ali_laptop] {
        assert_eq!(c.get::<UserInfo>("/v1/me").unwrap_err().code, Code::Unauthorized);
    }
    assert!(boss.get::<Vec<LockInfo>>(&format!("/v1/projects/{}/locks", p.id)).unwrap().is_empty());
    assert!(boss.poll(p.id).lock_version > lv);
    let users: Vec<UserInfo> = boss.get("/v1/users").unwrap();
    assert!(users.iter().any(|u| u.name == "Ali" && u.disabled));
    // Inviting the same name again re-enables the account.
    let ali3 = h.join("Ali", Role::Member);
    assert!(!ali3.get::<UserInfo>("/v1/me").unwrap().disabled);

    // Protocol mismatch.
    let inv = h.server().create_invite(InviteRequest { name: "Zed".into(), role: Role::Member, days: None, reset: false }).unwrap();
    let mut req = join_req(&inv.code, None);
    req.protocol = 999;
    assert_eq!(anon.post::<_, JoinReply>("/v1/join", &req).unwrap_err().code, Code::IncompatibleVersion);

    // Rate limit: ten failures a minute (one above: the reused invite), then even a valid code is refused.
    for _ in 0..9 {
        assert_eq!(anon.post::<_, JoinReply>("/v1/join", &join_req("wrong", None)).unwrap_err().code, Code::Unauthorized);
    }
    assert_eq!(anon.post::<_, JoinReply>("/v1/join", &join_req(&inv.code, None)).unwrap_err().code, Code::RateLimited);
}

#[test]
fn port_in_use_is_a_clear_error() {
    let mut h = Harness::new();
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = taken.local_addr().unwrap();
    h.stop();
    let server = Server::open(&h.data()).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let e = rt.block_on(server.clone().serve(vec![addr], std::future::pending())).unwrap_err();
    assert_eq!(e.code, Code::AlreadyExists, "{}", e.message);
    assert!(e.message.contains(&addr.port().to_string()));
    // A second process cannot open the same data directory.
    assert_eq!(Server::open(&h.data()).err().unwrap().code, Code::AlreadyExists);
    // An address that cannot be bound (not on this computer) only warns while loopback works.
    drop(taken);
    let unavailable: std::net::SocketAddr = format!("192.0.2.1:{}", addr.port()).parse().unwrap();
    let r = rt
        .block_on(async { server.clone().serve(vec![addr, unavailable], tokio::time::sleep(std::time::Duration::from_millis(300))).await });
    assert!(r.is_ok(), "{r:?}");
    let e = rt.block_on(server.clone().serve(vec![unavailable], std::future::pending())).unwrap_err();
    assert_eq!(e.code, Code::Invalid, "{}", e.message);
}

#[test]
fn concurrent_uploads_of_one_chunk() {
    let h = Harness::new();
    let (boss, p) = h.admin_project();
    let data = noise(2_500_000, 21);
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let (api, d) = (boss.clone(), data.clone());
            std::thread::spawn(move || api.upload(p, &d))
        })
        .collect();
    let ms: Vec<Manifest> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert!(ms.iter().all(|m| *m == ms[0]));
    boss.submit(p, "ws", vec![add("same.bin", &ms[0])]).unwrap();
    let r = maintenance::verify(&h.data()).unwrap();
    assert!(r.problems.is_empty(), "{:?}", r.problems);
    assert_eq!(r.chunks as usize, ms[0].chunks.len());
}

// ───────────────────────────── submit ─────────────────────────────

#[test]
fn submit_checks_collect_every_problem() {
    let h = Harness::new();
    let (boss, p) = h.admin_project();
    let ali = h.join("Ali", Role::Member);
    let (a, b, c) = (boss.upload(p, &noise(300_000, 1)), boss.upload(p, b"bee"), boss.upload(p, b"sea"));
    let c1 = boss.submit(p, "ws1", vec![add("a.uasset", &a), add("b.txt", &b), add("c.txt", &c)]).unwrap();
    assert_eq!(c1, 1);
    let info: Vec<ProjectInfo> = boss.get("/v1/projects").unwrap();
    assert_eq!((info[0].head, info[0].files, info[0].size), (1, 3, 300_006));

    // Outdated: someone else added the file meanwhile.
    let e = ali.submit(p, "wsA", vec![add("b.txt", &c)]).unwrap_err();
    assert_eq!(e.code, Code::Outdated);
    // Missing chunks.
    let (unsent, _) = frames(&noise(50_000, 2));
    let e = boss.submit(p, "ws1", vec![edit("c.txt", 1, &unsent)]).unwrap_err();
    assert_eq!((e.code, codes(&e)), (Code::MissingChunks, vec![("c.txt".into(), Code::MissingChunks)]));

    // Locked by another user; and by the same user in another workspace.
    assert_eq!(ali.lock(p, "wsA", "a.uasset", 1).granted, vec!["a.uasset".to_string()]);
    assert_eq!(boss.lock(p, "ws1", "a.uasset", 1).denied[0].code, Code::Locked);
    assert_eq!(boss.lock(p, "ws1", "b.txt", 1).granted.len(), 1);
    assert_eq!(boss.lock(p, "ws2", "b.txt", 1).denied[0].code, Code::Locked);
    let e = boss.submit(p, "ws2", vec![edit("b.txt", 1, &c)]).unwrap_err();
    assert_eq!(e.code, Code::Locked);

    // Everything at once: all problems come back together, the most relevant code on top.
    let e = boss
        .submit(
            p,
            "ws1",
            vec![edit("a.uasset", 1, &b), edit("b.txt", 0, &c), edit("c.txt", 1, &unsent), del("nope.txt", 0), add("../x", &b)],
        )
        .unwrap_err();
    assert_eq!(e.code, Code::Invalid);
    assert_eq!(
        codes(&e),
        vec![
            ("../x".into(), Code::Invalid),
            ("a.uasset".into(), Code::Locked),
            ("b.txt".into(), Code::Outdated),
            ("c.txt".into(), Code::MissingChunks),
            ("nope.txt".into(), Code::NotFound),
        ]
    );
    let e = boss.submit(p, "ws1", vec![edit("a.uasset", 1, &b), edit("b.txt", 0, &c), edit("c.txt", 1, &unsent)]).unwrap_err();
    assert_eq!(e.code, Code::Locked);
    assert_eq!(boss.poll(p).head, 1, "a refused submit writes nothing");

    // Success releases the caller's locks (and only for the submitted paths).
    let lv = boss.poll(p).lock_version;
    assert_eq!(boss.submit(p, "ws1", vec![edit("b.txt", 1, &c), del("c.txt", 1)]).unwrap(), 2);
    let locks: Vec<LockInfo> = boss.get(&format!("/v1/projects/{p}/locks")).unwrap();
    assert_eq!(locks.iter().map(|l| l.path.as_str()).collect::<Vec<_>>(), vec!["a.uasset"]);
    assert!(boss.poll(p).lock_version > lv);
    assert_eq!(boss.submit(p, "ws1", vec![]).unwrap_err().code, Code::NothingToSubmit);
    // Viewing a change and the history.
    let d: ChangeDetail = boss.get(&format!("/v1/projects/{p}/changes/2")).unwrap();
    assert_eq!(d.changed.len(), 2);
    assert_eq!((d.changed[0].op, d.changed[0].prev_rev, d.changed[0].prev_file_id.as_str()), (FileOp::Edit, 1, b.file_id.as_str()));
    assert_eq!(d.changed[1].op, FileOp::Delete);
    let hist: Vec<ChangeInfo> = boss.get(&format!("/v1/projects/{p}/history?path=c.txt")).unwrap();
    assert_eq!(hist.iter().map(|c| c.change).collect::<Vec<_>>(), vec![2, 1]);
    let hist: Vec<ChangeInfo> = boss.get(&format!("/v1/projects/{p}/history?before=2&limit=5")).unwrap();
    assert_eq!(hist.len(), 1);
    // Re-adding a deleted file works from base 0.
    assert_eq!(boss.submit(p, "ws1", vec![add("c.txt", &c)]).unwrap(), 3);
}

#[test]
fn submit_is_idempotent_by_nonce() {
    let h = Harness::new();
    let (boss, p) = h.admin_project();
    let m = boss.upload(p, b"data");
    let n = nonce();
    let c = boss.submit_nonce(p, "ws", vec![add("x.txt", &m)], &n).unwrap();
    // The retry would be outdated now, but the nonce answers with the original change.
    assert_eq!(boss.submit_nonce(p, "ws", vec![add("x.txt", &m)], &n).unwrap(), c);
    assert_eq!(boss.poll(p).head, c);
    // Whoever listens is woken, and finds one change.
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let s = h.server();
    rt.block_on(async { tokio::time::timeout(std::time::Duration::from_secs(5), s.submitted()).await }).unwrap();
    assert_eq!(s.changes_after(p, 0, 10).unwrap().iter().map(|c| c.change).collect::<Vec<_>>(), [c]);
    assert!(s.changes_after(p, c, 10).unwrap().is_empty());
    // Another user with the same nonce is a different submit.
    let ali = h.join("Ali", Role::Member);
    assert_eq!(ali.submit_nonce(p, "ws2", vec![add("x.txt", &m)], &n).unwrap_err().code, Code::Outdated);
}

#[test]
fn what_is_new_after_a_change() {
    let h = Harness::new();
    let (boss, p) = h.admin_project();
    let m = boss.upload(p, b"x");
    for i in 1..=4 {
        boss.submit(p, "ws", vec![add(&format!("b{i}"), &m), add(&format!("A{i}"), &m), add(&format!("c{i}"), &m)]).unwrap();
    }
    let s = h.server();
    let after = |n, most| s.changes_after(p, n, most).unwrap().iter().map(|c| c.change).collect::<Vec<_>>();
    assert_eq!((after(1, 10), after(0, 2), after(4, 2)), (vec![2, 3, 4], vec![3, 4], vec![]));
    assert_eq!(s.change_paths(p, 2, 2).unwrap(), ["A2", "b2"]);
    assert_eq!(s.projects().unwrap()[0].head, 4);
}

#[test]
fn file_and_folder_clashes() {
    let h = Harness::new();
    let (boss, p) = h.admin_project();
    let m = boss.upload(p, b"x");
    boss.submit(p, "ws", vec![add("a", &m)]).unwrap();
    let e = boss.submit(p, "ws", vec![add("A/b", &m)]).unwrap_err();
    assert_eq!(e.code, Code::AlreadyExists, "{}", e.message);
    // Same key twice in one request.
    let e = boss.submit(p, "ws", vec![add("q.txt", &m), add("Q.TXT", &m)]).unwrap_err();
    assert_eq!(e.code, Code::Invalid);
    // A file and a folder of the same name in one request.
    let e = boss.submit(p, "ws", vec![add("d", &m), add("d/e", &m)]).unwrap_err();
    assert_eq!(codes(&e), vec![("d/e".into(), Code::AlreadyExists)]);
    // Turning the file into a folder in one change is fine.
    let c = boss.submit(p, "ws", vec![del("a", 1), add("a/b", &m)]).unwrap();
    // Now `a` is a folder: a file named `a` clashes, unless its contents go in the same change.
    let e = boss.submit(p, "ws", vec![add("a", &m)]).unwrap_err();
    assert_eq!(e.code, Code::AlreadyExists);
    boss.submit(p, "ws", vec![del("a/b", c), add("a", &m)]).unwrap();
    let t = boss.tree(p, "").unwrap();
    assert_eq!(t.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), vec!["a"]);
    // Names that only look like prefixes do not clash.
    boss.submit(p, "ws", vec![add("ab/c", &m), add("a.txt", &m)]).unwrap();
}

#[test]
fn case_only_rename() {
    let h = Harness::new();
    let (boss, p) = h.admin_project();
    let m = boss.upload(p, b"hero");
    let c1 = boss.submit(p, "ws", vec![add("Art/Hero.png", &m)]).unwrap();
    let e = boss.submit(p, "ws", vec![add("art/hero.png", &m)]).unwrap_err();
    assert_eq!(e.code, Code::AlreadyExists);
    // A case-only rename is one edit whose path differs in case.
    let c2 = boss.submit(p, "ws", vec![edit("art/hero.png", c1, &m)]).unwrap();
    let t = boss.tree(p, "").unwrap();
    assert_eq!(t.files.len(), 1);
    assert_eq!((t.files[0].path.as_str(), t.files[0].rev), ("art/hero.png", c2));
    let delta = boss.tree(p, &format!("?since={c1}")).unwrap();
    assert_eq!(delta.files.iter().map(|f| (f.path.as_str(), f.deleted)).collect::<Vec<_>>(), vec![("art/hero.png", false)]);
    let fh: Vec<FileHead> = boss
        .post(&format!("/v1/projects/{p}/files"), &FileQuery { paths: vec!["ART/HERO.PNG".into(), "none".into()], at: Some(c1) })
        .unwrap();
    assert_eq!((fh[0].path.as_str(), fh[0].rev), ("Art/Hero.png", c1));
    assert_eq!((fh[1].rev, fh[1].deleted), (0, false));
}

#[test]
fn concurrent_submits_of_one_file_have_one_winner_and_no_gaps() {
    let h = Harness::new();
    let (boss, p) = h.admin_project();
    let base = boss.upload(p, b"v0");
    let c0 = boss.submit(p, "ws", vec![add("shared.txt", &base)]).unwrap();
    let threads: Vec<_> = (0..16)
        .map(|i| {
            let api = boss.clone();
            std::thread::spawn(move || {
                let m = api.upload(p, format!("v{}", i + 1).as_bytes());
                api.submit(p, &format!("ws{i}"), vec![edit("shared.txt", c0, &m)])
            })
        })
        .collect();
    let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert!(results.iter().filter_map(|r| r.as_ref().err()).all(|e| e.code == Code::Outdated));

    let threads: Vec<_> = (0..16)
        .map(|i| {
            let api = boss.clone();
            std::thread::spawn(move || {
                let m = api.upload(p, format!("own {i}").as_bytes());
                api.submit(p, "ws", vec![add(&format!("own/{i}.txt"), &m)]).unwrap()
            })
        })
        .collect();
    let changes: BTreeSet<u64> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(changes, (c0 + 2..=c0 + 17).collect());
    assert_eq!(boss.poll(p).head, c0 + 17);
    let hist: Vec<ChangeInfo> = boss.get(&format!("/v1/projects/{p}/history?limit=1000")).unwrap();
    assert_eq!(hist.iter().map(|c| c.change).collect::<Vec<_>>(), (1..=c0 + 17).rev().collect::<Vec<_>>());
}

#[test]
fn concurrent_lock_race_has_one_winner() {
    let h = Harness::new();
    let (boss, p) = h.admin_project();
    let ali = h.join("Ali", Role::Member);
    let threads: Vec<_> = (0..16)
        .map(|i| {
            let api = if i % 2 == 0 { boss.clone() } else { ali.clone() };
            std::thread::spawn(move || api.lock(p, &format!("ws{i}"), "Maps/Main.umap", 0))
        })
        .collect();
    let replies: Vec<LockReply> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(replies.iter().map(|r| r.granted.len()).sum::<usize>(), 1);
    assert!(replies.iter().flat_map(|r| &r.denied).all(|d| d.code == Code::Locked));
    // Taking a lock you hold and releasing one nobody holds both count as granted.
    let locks: Vec<LockInfo> = boss.get(&format!("/v1/projects/{p}/locks")).unwrap();
    let holder = if locks[0].user == "Boss" { &boss } else { &ali };
    assert_eq!(holder.lock(p, &locks[0].workspace, "maps/main.umap", 0).granted.len(), 1);
    let free = UnlockRequest { workspace: "wsX".into(), paths: vec!["free.txt".into()], force: false };
    assert_eq!(ali.post::<_, LockReply>(&format!("/v1/projects/{p}/unlock"), &free).unwrap().granted.len(), 1);
    // Forcing someone else's lock takes an admin; your own on another computer does not.
    let unlock = format!("/v1/projects/{p}/unlock");
    let force = UnlockRequest { workspace: "wsX".into(), paths: vec!["Maps/Main.umap".into()], force: true };
    let r: LockReply = boss.post(&unlock, &force).unwrap();
    assert_eq!(r.granted.len(), 1);
    assert_eq!(ali.lock(p, "lost-laptop", "Maps/Main.umap", 0).granted.len(), 1);
    let gentle = UnlockRequest { force: false, ..force.clone() };
    assert_eq!(ali.post::<_, LockReply>(&unlock, &gentle).unwrap().denied[0].code, Code::Locked);
    assert_eq!(ali.post::<_, LockReply>(&unlock, &force).unwrap().granted.len(), 1);
    assert_eq!(boss.lock(p, "wsB", "Maps/Main.umap", 0).granted.len(), 1);
    assert_eq!(ali.post::<_, LockReply>(&unlock, &force).unwrap().denied[0].code, Code::Forbidden);
    let r: LockReply = boss.post(&format!("/v1/projects/{p}/unlock"), &force).unwrap();
    assert_eq!(r.granted.len(), 1);
    assert!(boss.get::<Vec<LockInfo>>(&format!("/v1/projects/{p}/locks")).unwrap().is_empty());
    // A lock on an outdated base is refused.
    let m = boss.upload(p, b"m");
    boss.submit(p, "ws", vec![add("Maps/Main.umap", &m)]).unwrap();
    assert_eq!(ali.lock(p, "wsA", "Maps/Main.umap", 0).denied[0].code, Code::Outdated);
}

#[test]
fn tree_deltas_with_deletions_and_at() {
    let h = Harness::new();
    let (boss, p) = h.admin_project();
    let (m1, m2) = (boss.upload(p, b"one"), boss.upload(p, b"two"));
    assert_eq!(boss.submit(p, "ws", vec![add("a", &m1), add("b", &m1)]).unwrap(), 1);
    assert_eq!(boss.submit(p, "ws", vec![edit("a", 1, &m2)]).unwrap(), 2);
    assert_eq!(boss.submit(p, "ws", vec![del("b", 1)]).unwrap(), 3);
    assert_eq!(boss.submit(p, "ws", vec![add("c", &m1)]).unwrap(), 4);
    let view = |q: &str| {
        let t = boss.tree(p, q).unwrap();
        let mut v: Vec<_> = t.files.iter().map(|f| (f.path.clone(), f.rev, f.deleted)).collect();
        v.sort();
        (t.at, v)
    };
    let s = |p: &str, r, d| (p.to_string(), r, d);
    assert_eq!(view(""), (4, vec![s("a", 2, false), s("c", 4, false)]));
    assert_eq!(view("?since=1"), (4, vec![s("a", 2, false), s("b", 3, true), s("c", 4, false)]));
    assert_eq!(view("?since=2&at=3"), (3, vec![s("b", 3, true)]));
    assert_eq!(view("?at=1"), (1, vec![s("a", 1, false), s("b", 1, false)]));
    assert_eq!(view("?since=1&at=2"), (2, vec![s("a", 2, false)]));
    assert_eq!(view("?at=3"), (3, vec![s("a", 2, false)]));
    assert_eq!(view("?since=4"), (4, vec![]));
    let t = boss.tree(p, "").unwrap();
    assert_eq!(t.files.iter().find(|f| f.path == "a").unwrap().file_id, m2.file_id);
    assert_eq!(boss.tree(p, "?at=9").unwrap_err().code, Code::NotFound);
    assert_eq!(boss.tree(p, "?since=x").unwrap_err().code, Code::Invalid);
    assert_eq!(boss.tree(99, "").unwrap_err().code, Code::NotFound);
}

#[test]
fn tampered_content_is_refused() {
    let h = Harness::new();
    let (boss, p) = h.admin_project();
    let data = noise(3_000_000, 5);
    let (m, mut body) = frames(&data);
    // A frame whose bytes do not hash to its id.
    let last = body.len() - 1;
    body[last] ^= 1;
    let e = boss.post_raw(&format!("/v1/projects/{p}/chunks"), body).unwrap_err();
    assert_eq!(e.code, Code::Invalid);
    let missing: Vec<String> =
        boss.post(&format!("/v1/projects/{p}/chunks/missing"), &m.chunks.iter().map(|c| c.id.clone()).collect::<Vec<_>>()).unwrap();
    assert_eq!(missing.len(), m.chunks.len(), "nothing from a bad batch is trusted");
    // Truncated frames.
    let (_, body) = frames(b"short");
    assert_eq!(boss.post_raw(&format!("/v1/projects/{p}/chunks"), body[..10].to_vec()).unwrap_err().code, Code::Invalid);

    let m = boss.upload(p, &data);
    // A manifest that does not match its id.
    let mut bad = m.clone();
    bad.chunks.reverse();
    let e = boss.submit(p, "ws", vec![add("x.bin", &bad)]).unwrap_err();
    assert_eq!((e.code, codes(&e)), (Code::Invalid, vec![("x.bin".into(), Code::Invalid)]));
    let mut bad = m.clone();
    bad.size += 1;
    assert_eq!(boss.submit(p, "ws", vec![add("x.bin", &bad)]).unwrap_err().code, Code::Invalid);
    let c = boss.submit(p, "ws", vec![add("x.bin", &m)]).unwrap();

    // Reading back: manifests and chunks, only for ids the database knows.
    let ms: Vec<Manifest> = boss.post(&format!("/v1/projects/{p}/manifests"), &vec![m.file_id.clone()]).unwrap();
    assert_eq!(ms[0], m);
    let unknown = "0".repeat(64);
    assert_eq!(
        boss.post::<_, Vec<Manifest>>(&format!("/v1/projects/{p}/manifests"), &vec![unknown.clone()]).unwrap_err().code,
        Code::NotFound
    );
    assert_eq!(
        boss.post::<_, Vec<Manifest>>(&format!("/v1/projects/{p}/manifests"), &vec!["../etc".to_string()]).unwrap_err().code,
        Code::Invalid
    );
    let ids: Vec<String> = m.chunks.iter().map(|c| c.id.clone()).collect();
    let body = boss.post_raw(&format!("/v1/projects/{p}/chunks/get"), serde_json::to_vec(&ids).unwrap()).unwrap();
    let mut joined = Vec::new();
    for (id, stored) in chunk::read_frames(&body).unwrap() {
        joined.extend(chunk::open(&id, stored).unwrap());
    }
    assert_eq!(joined, data);
    let e = boss.post_raw(&format!("/v1/projects/{p}/chunks/get"), serde_json::to_vec(&vec![unknown]).unwrap()).unwrap_err();
    assert_eq!(e.code, Code::NotFound);
    assert_eq!(c, 1);
}

// ───────────────────────────── durability and maintenance ─────────────────────────────

#[test]
fn stray_untrusted_file_is_repaired_by_upload() {
    let mut h = Harness::new();
    let (boss, p) = h.admin_project();
    let data = noise(400_000, 9);
    let (m, body) = frames(&data);
    // A crash after writing (garbage) but before the row: a file nothing trusts.
    h.stop();
    for c in &m.chunks {
        std::fs::write(objects_file(&h.data(), &c.id), b"garbage from a crash").unwrap();
    }
    h.start();
    let boss = boss.at_port(h.port);
    let ids: Vec<String> = m.chunks.iter().map(|c| c.id.clone()).collect();
    let missing: Vec<String> = boss.post(&format!("/v1/projects/{p}/chunks/missing"), &ids).unwrap();
    assert_eq!(missing, ids);
    assert_eq!(boss.submit(p, "ws", vec![add("f.bin", &m)]).unwrap_err().code, Code::MissingChunks);
    boss.post_raw(&format!("/v1/projects/{p}/chunks"), body.clone()).unwrap();
    // Uploading again does not rewrite a trusted chunk (and still succeeds).
    boss.post_raw(&format!("/v1/projects/{p}/chunks"), body).unwrap();
    boss.submit(p, "ws", vec![add("f.bin", &m)]).unwrap();
    let r = maintenance::verify(&h.data()).unwrap();
    assert!(r.problems.is_empty(), "{:?}", r.problems);
    assert_eq!(r.chunks as usize, m.chunks.len());
}

#[test]
fn backup_restores_and_verify_detects_damage() {
    let h = Harness::new();
    let (boss, p) = h.admin_project();
    let data = noise(900_000, 3);
    let m = boss.upload(p, &data);
    boss.submit(p, "ws", vec![add("big.bin", &m)]).unwrap();
    let s = boss.upload(p, b"shelved work");
    let shelf: ShelfInfo = boss
        .post(&format!("/v1/projects/{p}/shelves"), &ShelveRequest { message: "wip".into(), agent: None, files: vec![add("wip.txt", &s)] })
        .unwrap();
    assert_eq!(shelf.files, 1);

    let to = h.dir.path().join("backup");
    assert_eq!(maintenance::backup(&h.data(), &h.data().join("inside")).unwrap_err().code, Code::Invalid);
    let r = maintenance::backup(&h.data(), &to).unwrap();
    assert!(r.problems.is_empty(), "{:?}", r.problems);
    assert_eq!(r.copied, r.chunks);
    assert_eq!(r.chunks as usize, m.chunks.len() + 1);
    // Incremental: nothing new to copy.
    let r2 = maintenance::backup(&h.data(), &to).unwrap();
    assert_eq!(r2.copied, 0);
    let v = maintenance::verify(&to).unwrap();
    assert!(v.problems.is_empty(), "{:?}", v.problems);

    // More small content later. An interrupted backup leaves only blobs the target's database does
    // not refer to: the previous backup stays valid.
    let more: Vec<Manifest> = (0..20).map(|i| boss.upload(p, format!("small file {i}").as_bytes())).collect();
    boss.submit(p, "ws", more.iter().enumerate().map(|(i, m)| add(&format!("more/{i}.txt"), m)).collect()).unwrap();
    set_small_blob(&to, &more[0].chunks[0].id, b"half-copied");
    assert!(maintenance::verify(&to).unwrap().problems.is_empty());
    // The next backup copies exactly the new blobs (and replaces the bad one).
    let r3 = maintenance::backup(&h.data(), &to).unwrap();
    assert!(r3.problems.is_empty(), "{:?}", r3.problems);
    assert_eq!(r3.copied, 20);
    assert_eq!(maintenance::backup(&h.data(), &to).unwrap().copied, 0);
    assert!(maintenance::verify(&to).unwrap().problems.is_empty());

    // The backup is a usable data directory with the same identity.
    {
        let b = Server::open(&to).unwrap();
        assert_eq!(b.info().server_id, h.server().info().server_id);
        assert_eq!(b.fingerprint(), h.server().fingerprint());
        assert_eq!(b.users().unwrap().len(), 1);
    }

    // Damage one object in the backup: verify notices, the original stays clean.
    let victim = objects_file(&to, &m.chunks[0].id);
    let mut bytes = std::fs::read(&victim).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0xff;
    std::fs::write(&victim, bytes).unwrap();
    let mut blob = small_blob(&to, &s.chunks[0].id).unwrap();
    let last = blob.len() - 1;
    blob[last] ^= 0xff;
    set_small_blob(&to, &s.chunks[0].id, &blob);
    let v = maintenance::verify(&to).unwrap();
    assert_eq!(v.problems.len(), 2, "{:?}", v.problems);
    assert!(v.problems.iter().any(|p| p.contains(&m.chunks[0].id)));
    assert!(v.problems.iter().any(|p| p.contains(&s.chunks[0].id)));
    std::fs::remove_file(objects_file(&to, &m.chunks[1 % m.chunks.len()].id)).unwrap();
    delete_small_blob(&to, &more[5].chunks[0].id);
    assert!(maintenance::verify(&to).unwrap().problems.len() >= 3);
    assert!(maintenance::verify(&h.data()).unwrap().problems.is_empty());
    // The next backup restores what is missing in the target.
    let r4 = maintenance::backup(&h.data(), &to).unwrap();
    assert_eq!(r4.copied, 2);
    assert!(small_blob(&to, &more[5].chunks[0].id).is_some());
}

#[test]
fn gc_keeps_shelved_content_in_both_stores() {
    let mut h = Harness::new();
    let (boss, p) = h.admin_project();
    let kept = boss.upload(p, b"submitted");
    boss.submit(p, "ws", vec![add("kept.txt", &kept)]).unwrap();
    let shelved_big = boss.upload(p, &noise(300_000, 11));
    let shelved_small = boss.upload(p, b"small shelved work");
    let shelf: ShelfInfo = boss
        .post(
            &format!("/v1/projects/{p}/shelves"),
            &ShelveRequest {
                message: "wip".into(),
                agent: None,
                files: vec![add("wip.bin", &shelved_big), add("wip.txt", &shelved_small), del("kept.txt", 1)],
            },
        )
        .unwrap();
    let detail: ShelfDetail = boss.get(&format!("/v1/projects/{p}/shelves/{}", shelf.id)).unwrap();
    assert_eq!(detail.changed.len(), 3);
    assert_eq!(detail.changed[1].manifest.as_ref().unwrap(), &shelved_big);
    let orphan_small = boss.upload(p, b"uploaded, never submitted");
    let orphan_big = boss.upload(p, &noise(200_000, 12));
    let (unsent, _) = frames(b"never uploaded");
    let e = boss
        .post::<_, ShelfInfo>(
            &format!("/v1/projects/{p}/shelves"),
            &ShelveRequest { message: "x".into(), agent: None, files: vec![add("y", &unsent)] },
        )
        .unwrap_err();
    assert_eq!(e.code, Code::MissingChunks);
    let ali = h.join("Ali", Role::Member);
    assert_eq!(ali.delete(&format!("/v1/projects/{p}/shelves/{}", shelf.id)).unwrap_err().code, Code::Forbidden);

    assert_eq!(maintenance::gc(&h.data()).unwrap_err().code, Code::AlreadyExists, "gc refuses while serving");
    h.stop();
    let data = h.data();
    // Strays: a file nothing trusts, a blob nothing trusts, and a file for a chunk that lives in small.db.
    let stray = objects_file(&data, &"ab".repeat(32));
    std::fs::write(&stray, b"stray").unwrap();
    set_small_blob(&data, &"cd".repeat(32), b"stray blob");
    let misplaced = objects_file(&data, &kept.chunks[0].id);
    std::fs::write(&misplaced, b"not needed").unwrap();
    // Young unreferenced chunks survive (an upload may be waiting for its submit).
    let r = maintenance::gc(&data).unwrap();
    assert_eq!(r.removed, 3, "{r:?}");
    assert!(!stray.exists() && !misplaced.exists());
    assert!(small_blob(&data, &"cd".repeat(32)).is_none());
    assert!(small_blob(&data, &orphan_small.chunks[0].id).is_some());
    let c = rusqlite::Connection::open(data.join("ambar.db")).unwrap();
    c.execute("UPDATE chunks SET created = 0", []).unwrap();
    drop(c);
    let r = maintenance::gc(&data).unwrap();
    assert_eq!(r.removed, 2, "only the orphans go");
    assert!(small_blob(&data, &orphan_small.chunks[0].id).is_none());
    assert!(!objects_file(&data, &orphan_big.chunks[0].id).exists());
    for c in &shelved_big.chunks {
        assert!(objects_file(&data, &c.id).exists());
    }
    for c in shelved_small.chunks.iter().chain(&kept.chunks) {
        assert!(small_blob(&data, &c.id).is_some());
    }
    assert!(maintenance::verify(&data).unwrap().problems.is_empty());

    // Once the shelf is gone its content may go too.
    h.start();
    let boss = h.join("Boss", Role::Admin);
    boss.delete(&format!("/v1/projects/{p}/shelves/{}", shelf.id)).unwrap();
    assert!(boss.get::<Vec<ShelfInfo>>(&format!("/v1/projects/{p}/shelves")).unwrap().is_empty());
    h.stop();
    let r = maintenance::gc(&data).unwrap();
    assert_eq!(r.removed as usize, shelved_big.chunks.len() + 1);
    assert!(small_blob(&data, &shelved_small.chunks[0].id).is_none());
    assert!(small_blob(&data, &kept.chunks[0].id).is_some());
    assert!(maintenance::verify(&data).unwrap().problems.is_empty());
}

#[test]
fn small_chunks_live_in_small_db_and_survive_a_crash_between_commits() {
    let mut h = Harness::new();
    let (boss, p) = h.admin_project();
    let small: Vec<Vec<u8>> = (0..50).map(|i| noise(1_000 + i * 2_000, i as u64 + 100)).collect();
    let (ms, body): (Vec<Manifest>, Vec<Vec<u8>>) = small.iter().map(|d| frames(d)).unzip();
    let victim = ms[7].chunks[0].id.clone();
    // A crash after the small.db commit and before the ambar.db one: blobs without rows, one of them
    // with the wrong bytes.
    h.stop();
    set_small_blob(&h.data(), &victim, b"garbage from a crash");
    h.start();
    let boss = boss.at_port(h.port);
    let ids: Vec<String> = ms.iter().map(|m| m.chunks[0].id.clone()).collect();
    let missing: Vec<String> = boss.post(&format!("/v1/projects/{p}/chunks/missing"), &ids).unwrap();
    assert_eq!(missing, ids);
    assert_eq!(boss.submit(p, "ws", vec![add("v.txt", &ms[7])]).unwrap_err().code, Code::MissingChunks);
    boss.post_raw(&format!("/v1/projects/{p}/chunks"), body.concat()).unwrap();
    for id in &ids {
        assert!(small_blob(&h.data(), id).is_some());
        assert!(!objects_file(&h.data(), id).exists(), "small chunks are not files");
    }
    let files: Vec<SubmitFile> = ms.iter().enumerate().map(|(i, m)| add(&format!("s/{i}.txt"), m)).collect();
    boss.submit(p, "ws", files).unwrap();
    // Read back a mix of small and big chunks in one request, in the order asked.
    let big = boss.upload(p, &noise(700_000, 3));
    let mut want: Vec<String> = big.chunks.iter().map(|c| c.id.clone()).collect();
    want.insert(0, ids[7].clone());
    want.push(ids[0].clone());
    let reply = boss.post_raw(&format!("/v1/projects/{p}/chunks/get"), serde_json::to_vec(&want).unwrap()).unwrap();
    let got = chunk::read_frames(&reply).unwrap();
    assert_eq!(got.iter().map(|(id, _)| hex::encode(id)).collect::<Vec<_>>(), want);
    assert_eq!(chunk::open(&got[0].0, got[0].1).unwrap(), small[7]);
    let r = maintenance::verify(&h.data()).unwrap();
    assert!(r.problems.is_empty(), "{:?}", r.problems);

    // Damage a small blob behind the server's back (same length): reads and verify notice.
    h.stop();
    let mut bytes = small_blob(&h.data(), &ids[3]).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0xff;
    set_small_blob(&h.data(), &ids[3], &bytes);
    let r = maintenance::verify(&h.data()).unwrap();
    assert_eq!(r.problems.len(), 1, "{:?}", r.problems);
    assert!(r.problems[0].contains(&ids[3]));
    delete_small_blob(&h.data(), &ids[4]);
    h.start();
    let boss = boss.at_port(h.port);
    let e = boss.post_raw(&format!("/v1/projects/{p}/chunks/get"), serde_json::to_vec(&vec![ids[4].clone()]).unwrap()).unwrap_err();
    assert_eq!(e.code, Code::Corrupt);
    assert!(!e.message.contains(&h.data().display().to_string()), "no host paths in errors");
}

#[test]
fn small_db_layout() {
    let h = Harness::new();
    let c = rusqlite::Connection::open(h.data().join("small.db")).unwrap();
    let page: i64 = c.query_row("PRAGMA page_size", [], |r| r.get(0)).unwrap();
    let vacuum: i64 = c.query_row("PRAGMA auto_vacuum", [], |r| r.get(0)).unwrap();
    let mode: String = c.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
    assert_eq!((page, vacuum, mode.as_str()), (16384, 2, "wal"));
}
