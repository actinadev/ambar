//! Abuse cases: stale authority, malformed content, slow and greedy clients, incomplete backups.
mod common;

use ambar_core::chunk;
use ambar_core::model::*;
use ambar_server::{Server, maintenance};
use common::*;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

fn invite(api: &Api, name: &str, role: Role) -> R<InviteReply> {
    api.post("/v1/invites", &InviteRequest { name: name.into(), role, days: None, reset: false })
}

fn join(h: &Harness, code: &str) -> R<JoinReply> {
    h.client(None).post("/v1/join", &join_req(code, None))
}

fn revoke(api: &Api, name: &str) {
    let _: serde_json::Value = api.post(&format!("/v1/users/{name}/revoke"), &()).unwrap();
}

// ───────────────────────────── invites ─────────────────────────────

#[test]
fn an_invite_never_changes_the_role_of_an_existing_account() {
    let h = Harness::new();
    let boss = h.join("Boss", Role::Admin);
    let ali = h.join("Ali", Role::Member);

    // Another computer for Ali: only with Ali's role.
    let e = invite(&boss, "ALI", Role::Viewer).unwrap_err();
    assert_eq!(e.code, Code::AlreadyExists);
    assert!(e.message.contains("member"), "{}", e.message);
    let e = invite(&boss, "boss", Role::Viewer).unwrap_err();
    assert_eq!(e.code, Code::AlreadyExists, "a viewer invite must not hand out an admin's account");
    let laptop = join(&h, &invite(&boss, "ali", Role::Member).unwrap().code).unwrap();
    assert_eq!((laptop.user.name.as_str(), laptop.user.role), ("Ali", Role::Member));
    assert_eq!(ali.get::<UserInfo>("/v1/me").unwrap().role, Role::Member);

    // Two invites for a name nobody has yet, with different roles: the first one used decides.
    let as_viewer = invite(&boss, "Cem", Role::Viewer).unwrap();
    let as_admin = invite(&boss, "Cem", Role::Admin).unwrap();
    let cem = join(&h, &as_viewer.code).unwrap();
    assert_eq!(cem.user.role, Role::Viewer);
    let e = join(&h, &as_admin.code).unwrap_err();
    assert_eq!(e.code, Code::AlreadyExists, "{}", e.message);
    let users: Vec<UserInfo> = boss.get("/v1/users").unwrap();
    assert_eq!(users.iter().find(|u| u.name == "Cem").unwrap().role, Role::Viewer);
}

#[test]
fn revoking_kills_open_invites() {
    let h = Harness::new();
    let boss = h.join("Boss", Role::Admin);
    let first = invite(&boss, "Bob", Role::Member).unwrap();
    let spare = invite(&boss, "Bob", Role::Member).unwrap();
    join(&h, &first.code).unwrap();
    revoke(&boss, "Bob");
    assert_eq!(join(&h, &spare.code).unwrap_err().code, Code::Unauthorized, "an invite from before the revocation");
    let users: Vec<UserInfo> = boss.get("/v1/users").unwrap();
    assert!(users.iter().find(|u| u.name == "Bob").unwrap().disabled);
    // A new invite re-enables the account, with the role it names.
    let again = join(&h, &invite(&boss, "Bob", Role::Viewer).unwrap().code).unwrap();
    assert_eq!((again.user.role, again.user.disabled), (Role::Viewer, false));
}

// ───────────────────────────── stale authority ─────────────────────────────

/// Starts `path` with a body that stops halfway, revokes `victim` meanwhile, then sends the rest.
fn revoked_midway(h: &Harness, boss: &Api, api: &Api, victim: &str, path: &str, body: Vec<u8>) -> AmbarError {
    let (reader, gate) = Gated::new(body, 10);
    let (api, path) = (api.clone(), path.to_string());
    let t = std::thread::spawn(move || api.post_reader(&path, reader));
    // Long enough for the request head to be authenticated.
    std::thread::sleep(Duration::from_millis(500));
    revoke(boss, victim);
    gate.send(()).unwrap();
    let _ = h;
    t.join().unwrap().unwrap_err()
}

#[test]
fn a_revoked_user_cannot_finish_a_request_started_before() {
    let h = Harness::new();
    let (boss, p) = h.admin_project();
    let ali = h.join("Ali", Role::Member);
    let m = ali.upload(p, b"content");

    let lock = LockRequest {
        workspace: "ws".into(),
        device: "pc".into(),
        agent: None,
        files: vec![LockFile { path: "Hero.uasset".into(), base_rev: 0 }],
    };
    let e = revoked_midway(&h, &boss, &ali, "Ali", &format!("/v1/projects/{p}/lock"), serde_json::to_vec(&lock).unwrap());
    assert_eq!(e.code, Code::Unauthorized, "{}", e.message);
    assert!(boss.get::<Vec<LockInfo>>(&format!("/v1/projects/{p}/locks")).unwrap().is_empty());

    let bob = h.join("Bob", Role::Member);
    let submit = SubmitRequest {
        workspace: "ws".into(),
        message: "late".into(),
        files: vec![add("a.txt", &m)],
        agent: None,
        keep_locks: false,
        nonce: nonce(),
    };
    let e = revoked_midway(&h, &boss, &bob, "Bob", &format!("/v1/projects/{p}/submit"), serde_json::to_vec(&submit).unwrap());
    assert_eq!(e.code, Code::Unauthorized, "{}", e.message);
    assert_eq!(boss.poll(p).head, 0);

    // An admin revoked while minting an invite.
    let carl = h.join("Carl", Role::Admin);
    let req = InviteRequest { name: "Mallory".into(), role: Role::Admin, days: None, reset: false };
    let e = revoked_midway(&h, &boss, &carl, "Carl", "/v1/invites", serde_json::to_vec(&req).unwrap());
    assert_eq!(e.code, Code::Unauthorized, "{}", e.message);
}

// ───────────────────────────── content ─────────────────────────────

/// A manifest that is consistent in itself but claims `len` bytes for an existing chunk.
fn lying_manifest(id: &str, len: u32, times: usize) -> Manifest {
    let refs = vec![ChunkRef { id: id.into(), len }; times];
    Manifest { file_id: chunk::file_id(&refs).unwrap(), size: len as u64 * times as u64, chunks: refs }
}

#[test]
fn manifest_lengths_must_match_the_stored_chunks() {
    let mut h = Harness::new();
    let (boss, p) = h.admin_project();
    let real = boss.upload(p, b"x");
    let fake = lying_manifest(&real.chunks[0].id, 4 << 20, 1);
    let e = boss.submit(p, "ws", vec![add("evil.bin", &fake)]).unwrap_err();
    assert_eq!(e.code, Code::Invalid, "{}", e.message);
    let shelve = ShelveRequest { message: "m".into(), agent: None, files: vec![add("evil.bin", &fake)] };
    let e = boss.post::<_, ShelfInfo>(&format!("/v1/projects/{p}/shelves"), &shelve).unwrap_err();
    assert_eq!(e.code, Code::Invalid, "{}", e.message);
    assert_eq!(boss.submit(p, "ws", vec![add("fine.bin", &real)]).unwrap(), 1);

    // verify finds such a manifest should one ever reach the database.
    h.stop();
    let blob: Vec<u8> = hex::decode(&fake.chunks[0].id).unwrap().into_iter().chain((4u32 << 20).to_le_bytes()).collect();
    let c = rusqlite::Connection::open(h.data().join("ambar.db")).unwrap();
    c.execute("INSERT INTO manifests (file_id, size, chunks) VALUES (?1, ?2, ?3)", rusqlite::params![fake.file_id, 4i64 << 20, blob])
        .unwrap();
    drop(c);
    let r = maintenance::verify(&h.data()).unwrap();
    assert!(r.problems.iter().any(|p| p.contains(&fake.file_id)), "{:?}", r.problems);
}

#[test]
fn a_file_has_no_more_chunks_than_one_manifests_reply_holds() {
    let h = Harness::new();
    let (boss, p) = h.admin_project();
    let real = boss.upload(p, b"y");
    let huge = lying_manifest(&real.chunks[0].id, 1, 1_000_001);
    let e = boss.submit(p, "ws", vec![add("huge.bin", &huge)]).unwrap_err();
    assert_eq!(e.code, Code::Invalid, "{}", e.message);
}

#[test]
fn stored_chunks_are_bounded_by_their_content() {
    let mut h = Harness::new();
    let (boss, p) = h.admin_project();
    // A valid zstd stream for 3 bytes behind 200 KB of skippable padding.
    let raw = b"abc";
    let id = chunk::chunk_id(raw);
    let mut stored = Vec::new();
    stored.extend_from_slice(&0x184D_2A50u32.to_le_bytes());
    stored.extend_from_slice(&200_000u32.to_le_bytes());
    stored.resize(stored.len() + 200_000, 0);
    stored.extend_from_slice(&chunk::compress(raw).unwrap());
    assert_eq!(chunk::open(&id, &stored).unwrap(), raw, "zstd accepts the padding");
    let mut body = Vec::new();
    chunk::write_frame(&mut body, &id, &stored);
    let e = boss.post_raw(&format!("/v1/projects/{p}/chunks"), body).unwrap_err();
    assert_eq!(e.code, Code::Invalid, "{}", e.message);

    // Downloads are capped by what they put in memory, not only by the content's size.
    let m = boss.upload(p, b"small");
    h.stop();
    let c = rusqlite::Connection::open(h.data().join("ambar.db")).unwrap();
    c.execute("UPDATE chunks SET stored_len = 100000000 WHERE id = ?1", [hex::decode(&m.chunks[0].id).unwrap()]).unwrap();
    drop(c);
    h.start();
    let boss = boss.at_port(h.port);
    let ids = serde_json::to_vec(&[&m.chunks[0].id]).unwrap();
    let e = boss.post_raw(&format!("/v1/projects/{p}/chunks/get"), ids).unwrap_err();
    assert_eq!(e.code, Code::Invalid, "{}", e.message);
}

// ───────────────────────────── consistency ─────────────────────────────

#[test]
fn tree_never_mixes_two_snapshots() {
    let h = Harness::new();
    let (boss, p) = h.admin_project();
    let a = boss.upload(p, b"one");
    let b = boss.upload(p, b"two");
    let files: Vec<SubmitFile> = (0..20).map(|i| add(&format!("f{i}.txt"), &a)).collect();
    boss.submit(p, "ws", files).unwrap();
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader = {
        let (api, done) = (boss.clone(), done.clone());
        std::thread::spawn(move || {
            let mut torn = 0;
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                let t = api.tree(p, "?since=0").unwrap();
                torn += usize::from(t.files.iter().any(|f| f.rev > t.at) || t.files.len() != 20);
            }
            torn
        })
    };
    let started = Instant::now();
    let mut rev = [1u64; 20];
    for n in 0..300 {
        let i = n % 20;
        let m = if n % 2 == 0 { &b } else { &a };
        rev[i] = boss.submit(p, "ws", vec![edit(&format!("f{i}.txt"), rev[i], m)]).unwrap();
        if started.elapsed() > Duration::from_secs(8) {
            break;
        }
    }
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(reader.join().unwrap(), 0, "tree replies mixing two states");
}

// ───────────────────────────── greedy clients ─────────────────────────────

#[test]
fn one_member_cannot_take_every_submit_slot() {
    let h = Harness::new();
    let (boss, p) = h.admin_project();
    let ali = h.join("Ali", Role::Member);
    let m = boss.upload(p, b"z");
    let req = SubmitRequest {
        workspace: "ws".into(),
        message: "slow".into(),
        files: vec![add("slow.txt", &m)],
        agent: None,
        keep_locks: false,
        nonce: nonce(),
    };
    let body = serde_json::to_vec(&req).unwrap();
    let mut gates = Vec::new();
    let mut threads = Vec::new();
    for _ in 0..3 {
        let (reader, gate) = Gated::new(body.clone(), 10);
        let api = ali.clone();
        threads.push(std::thread::spawn(move || api.post_reader(&format!("/v1/projects/{p}/submit"), reader)));
        gates.push(gate);
    }
    std::thread::sleep(Duration::from_millis(500));
    let quick = boss.with_timeout(Duration::from_secs(5)).submit(p, "ws", vec![add("quick.txt", &m)]);
    drop(gates);
    for t in threads {
        let _ = t.join().unwrap();
    }
    assert_eq!(quick.unwrap(), 1);
}

#[test]
fn connections_per_address_are_limited() {
    let h = Harness::new();
    let addr = format!("127.0.0.1:{}", h.port);
    let mut held: Vec<std::net::TcpStream> = (0..300).map(|_| std::net::TcpStream::connect(&addr).unwrap()).collect();
    let closed = |s: &mut std::net::TcpStream| {
        s.set_read_timeout(Some(Duration::from_millis(1500))).unwrap();
        let mut b = [0u8; 1];
        match s.read(&mut b) {
            Ok(0) => true,
            Ok(_) => false,
            Err(e) => !matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut),
        }
    };
    assert!(!closed(&mut held[0]), "the first connections are served");
    assert!(closed(held.last_mut().unwrap()), "connections beyond the limit are closed");
    held.clear();
    std::thread::sleep(Duration::from_millis(300));
    let info: ServerInfo = h.client(None).get("/v1/info").unwrap();
    assert_eq!(info.name, "Test server");
}

// ───────────────────────────── backup ─────────────────────────────

fn backup_head(dst: &Path) -> i64 {
    let c = rusqlite::Connection::open(dst.join("ambar.db")).unwrap();
    c.query_row("SELECT head FROM projects", [], |r| r.get(0)).unwrap()
}

/// Every file below `dir` with its content.
fn everything(dir: &Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
    let mut out = std::collections::BTreeMap::new();
    for e in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
        if e.is_dir() {
            out.insert(e.clone(), vec![]);
            out.extend(everything(&e));
        } else {
            out.insert(e.clone(), std::fs::read(&e).unwrap());
        }
    }
    out
}

/// The automatic backup runs with nobody watching: whatever has the place of the backup disk stays untouched.
#[test]
fn a_backup_never_goes_to_the_wrong_folder() {
    let h = Harness::new();
    let dir = h.dir.path();
    let (data, mine) = (h.data(), dir.join("mine"));

    // No folder, an empty one, one with other files.
    let (gone, empty) = (dir.join("gone").join("backup"), dir.join("empty"));
    std::fs::create_dir(&empty).unwrap();
    for to in [&gone, &empty] {
        assert_eq!(maintenance::backup_again(&data, to).unwrap_err().code, Code::NotFound);
    }
    assert!(!dir.join("gone").exists() && everything(&empty).is_empty());
    std::fs::write(empty.join("photo.jpg"), b"x").unwrap();
    assert_eq!(maintenance::backup_again(&data, &empty).unwrap_err().code, Code::NotFound);
    assert_eq!(everything(&empty).len(), 1);

    // Another server's data, whether it is a backup or the server itself.
    let other = dir.join("other");
    Server::init(&other, "Other team").unwrap();
    let before = everything(&other);
    for f in [maintenance::backup, maintenance::backup_again] {
        let e = f(&data, &other).unwrap_err();
        assert!(e.code == Code::AlreadyExists && e.message.contains("Other team"), "{e:?}");
    }
    // Nor when it is not clear whose it is.
    std::fs::write(other.join("server.json"), b"{ half").unwrap();
    assert_eq!(maintenance::backup(&data, &other).unwrap_err().code, Code::Corrupt);
    std::fs::remove_file(other.join("server.json")).unwrap();
    assert_eq!(maintenance::backup(&data, &other).unwrap_err().code, Code::AlreadyExists);
    let mut after = everything(&other);
    after.insert(other.join("server.json"), before[&other.join("server.json")].clone());
    assert_eq!(after, before);

    // A new folder is fine by hand, and from then on by itself.
    maintenance::backup(&data, &mine).unwrap();
    maintenance::backup_again(&data, &mine).unwrap();
    // So is one whose first backup was interrupted before it was installed.
    for f in ["server.json", "ambar.db"] {
        std::fs::remove_file(mine.join(f)).unwrap();
    }
    maintenance::backup(&data, &mine).unwrap();
    assert!(maintenance::verify(&mine).unwrap().problems.is_empty());
}

#[test]
fn an_incomplete_backup_keeps_the_previous_one() {
    let mut h = Harness::new();
    let (boss, p) = h.admin_project();
    let big = |seed| boss.upload(p, &noise(600_000, seed));
    let m1 = big(11);
    boss.submit(p, "ws", vec![add("a.bin", &m1)]).unwrap();
    let dst = h.dir.path().join("backup");
    let r = maintenance::backup(&h.data(), &dst).unwrap();
    assert!(r.problems.is_empty(), "{:?}", r.problems);
    assert_eq!(backup_head(&dst), 1);

    // The target cannot take a new chunk: the previous backup stays as it was.
    let m2 = big(21);
    boss.submit(p, "ws", vec![add("b.bin", &m2)]).unwrap();
    let blocked = objects_file(&dst, &m2.chunks[0].id);
    std::fs::create_dir_all(blocked.join("x")).unwrap();
    let e = maintenance::backup(&h.data(), &dst).unwrap_err();
    assert!(e.message.contains(&m2.chunks[0].id), "{}", e.message);
    assert_eq!(backup_head(&dst), 1);
    std::fs::remove_dir_all(&blocked).unwrap();
    let r = maintenance::backup(&h.data(), &dst).unwrap();
    assert!(r.problems.is_empty(), "{:?}", r.problems);
    assert_eq!(backup_head(&dst), 2);

    // Damaged on the server after it was backed up: the backup's copy is good, nothing is missing.
    std::fs::write(objects_file(&h.data(), &m2.chunks[0].id), b"rot").unwrap();
    let r = maintenance::backup(&h.data(), &dst).unwrap();
    assert!(r.problems.is_empty(), "{:?}", r.problems);

    // Damaged before any backup held it: that chunk is lost either way, so the backup still takes
    // everything else, and says what it could not save.
    let m3 = big(31);
    boss.submit(p, "ws", vec![add("c.bin", &m3)]).unwrap();
    std::fs::remove_file(objects_file(&h.data(), &m3.chunks[0].id)).unwrap();
    let r = maintenance::backup(&h.data(), &dst).unwrap();
    assert_eq!(r.problems.len(), 1, "{:?}", r.problems);
    assert!(r.problems[0].contains(&m3.chunks[0].id), "{:?}", r.problems);
    assert_eq!(backup_head(&dst), 3);
    let r = maintenance::backup(&h.data(), &dst).unwrap();
    assert_eq!(r.problems.len(), 1, "a later backup is not blocked by it: {:?}", r.problems);

    // gc waits for a backup that reads the stopped server's directory.
    h.stop();
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(h.data().join("maintenance.lock")).unwrap();
    lock.lock_shared().unwrap();
    assert_eq!(maintenance::gc(&h.data()).unwrap_err().code, Code::AlreadyExists);
    lock.unlock().unwrap();
    maintenance::gc(&h.data()).unwrap();
}
