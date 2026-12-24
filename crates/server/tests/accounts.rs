//! DESIGN §12: passwords, sessions, roles and the limits on guessing.
mod common;

use ambar_core::model::*;
use common::*;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

const NEW: &str = "another long one";

fn invite(api: &Api, name: &str, role: Role, reset: bool) -> R<String> {
    api.post::<_, InviteReply>("/v1/invites", &InviteRequest { name: name.into(), role, days: None, reset }).map(|r| r.code)
}

fn join_with(h: &Harness, code: &str, name: Option<&str>, password: Option<&str>) -> R<JoinReply> {
    let req = JoinRequest { password: password.map(|p| Secret(p.into())), ..join_req(code, name) };
    h.client(None).post("/v1/join", &req)
}

fn change(api: &Api, current: Option<&str>, new: &str) -> R<serde_json::Value> {
    api.post("/v1/password", &PasswordRequest { current: current.map(|p| Secret(p.into())), new: Secret(new.into()) })
}

fn me(api: &Api) -> R<UserInfo> {
    api.get("/v1/me")
}

fn db(h: &Harness) -> rusqlite::Connection {
    let c = rusqlite::Connection::open(h.data().join("ambar.db")).unwrap();
    c.busy_timeout(Duration::from_secs(10)).unwrap();
    c
}

fn code<T>(r: R<T>) -> Code {
    r.err().expect("must fail").code
}

#[test]
fn an_invite_makes_an_account_and_a_password_opens_it_anywhere() {
    let h = Harness::new();
    let boss = h.join("Boss", Role::Admin);
    let inv = invite(&boss, "Ayşe", Role::Member, false).unwrap();
    // None of these uses the invite up.
    assert_eq!(code(join_with(&h, &inv, None, None)), Code::PasswordRequired);
    assert_eq!(code(join_with(&h, &inv, None, Some(""))), Code::PasswordRequired);
    for bad in ["short", "password123", "AYŞE ", &"x".repeat(300)] {
        assert_eq!(code(join_with(&h, &inv, None, Some(bad))), Code::Invalid, "{bad}");
    }
    let joined = join_with(&h, &inv, None, Some("güneş ışığı")).unwrap();
    assert!(joined.user.password_set);

    // Any computer: name in any case, letters composed or not.
    let anon = h.client(None);
    let r = anon.login(" aYŞE ", "gu\u{308}nes\u{327} \u{131}s\u{327}\u{131}g\u{306}\u{131}").unwrap();
    assert_eq!((r.user.name.as_str(), r.server.name.as_str()), ("Ayşe", "Test server"));
    assert_eq!(me(&h.client(Some(&r.token))).unwrap().name, "Ayşe");
    assert_eq!(me(&h.client(Some(&joined.token))).unwrap().name, "Ayşe");

    // One answer for every way to fail.
    let gone = h.join("Gone", Role::Member);
    boss.post::<_, serde_json::Value>("/v1/users/Gone/revoke", &()).unwrap();
    assert_eq!(code(me(&gone)), Code::Unauthorized);
    db(&h).execute("INSERT INTO users (name, name_key, role, created) VALUES ('Old', 'old', 'member', 1)", []).unwrap();
    let answers: Vec<String> =
        [("Ayşe", "wrong password"), ("Nobody", "wrong password"), ("Gone", PASSWORD), ("Old", PASSWORD), ("Old", "")]
            .iter()
            .map(|(u, p)| serde_json::to_string(&anon.login(u, p).unwrap_err()).unwrap())
            .collect();
    assert!(answers.iter().all(|a| *a == answers[0]) && answers[0].contains("bad_login"), "{answers:?}");
    let mut req = LoginRequest { user: "Ayşe".into(), password: Secret("x".into()), remember: true, device: "d".into(), protocol: 9 };
    assert_eq!(code(anon.post::<_, JoinReply>("/v1/login", &req)), Code::IncompatibleVersion);
    req.protocol = PROTOCOL_VERSION;

    // A malformed request is not quoted back: the wrong part could be the password.
    let e = anon.post_raw("/v1/login", br#"{"user":"a","password":123456789,"device":"d","protocol":1}"#.to_vec()).unwrap_err();
    assert!(e.code == Code::Invalid && !e.message.contains("123456789"), "{}", e.message);

    // Everybody sees who is on the server, and nothing about how they sign in.
    let list = h.client(Some(&joined.token)).get::<serde_json::Value>("/v1/users").unwrap();
    assert_eq!(list.as_array().unwrap().len(), 4);
    let text = list.to_string();
    assert!(!text.contains("argon2") && !text.contains("token"), "{text}");
    let keys: Vec<&String> = list[0].as_object().unwrap().keys().collect();
    assert_eq!(keys.len(), 6, "a new field on users is visible to everybody: {keys:?}");
}

/// The unknown name must not be told apart by how long the answer takes.
#[test]
fn an_unknown_name_takes_as_long_as_a_wrong_password() {
    let h = Harness::new();
    h.join("Boss", Role::Admin);
    let median = |user: &str, last: u8| {
        let api = h.client(None).at_address(Ipv4Addr::new(127, 0, 0, last));
        let mut t: Vec<Duration> = (0..7)
            .map(|_| {
                let started = Instant::now();
                assert_eq!(code(api.login(user, "wrong password")), Code::BadLogin);
                started.elapsed()
            })
            .collect();
        t.sort();
        t[3].as_secs_f64()
    };
    if cfg!(target_os = "macos") {
        return; // Only 127.0.0.1 is bound there.
    }
    let (known, unknown) = (median("Boss", 2), median("Nobody", 3));
    println!("wrong password {known:.4} s, unknown name {unknown:.4} s");
    assert!(unknown > known / 3.0 && known > unknown / 3.0, "{known} {unknown}");
}

#[test]
fn an_invite_for_an_account_needs_its_password_and_a_reset_replaces_it() {
    let h = Harness::new();
    let boss = h.join("Boss", Role::Admin);
    let ali = h.join("Ali", Role::Member);
    let inv = invite(&boss, "ali", Role::Member, false).unwrap();
    let e = join_with(&h, &inv, None, None).unwrap_err();
    assert!(e.code == Code::PasswordRequired && e.message.contains("already"), "{}", e.message);
    assert_eq!(code(join_with(&h, &inv, None, Some(NEW))), Code::BadLogin, "a leaked link opens nothing");
    let second = join_with(&h, &inv, None, Some(PASSWORD)).unwrap();
    assert_eq!(second.user.name, "Ali");

    // Reset links: only for an account there is, only for admins to make, and only for that account.
    assert_eq!(code(invite(&boss, "Nobody", Role::Member, true)), Code::NotFound);
    assert_eq!(code(invite(&ali, "Ali", Role::Member, true)), Code::Forbidden);
    let reset = invite(&boss, "ali", Role::Viewer, true).unwrap();
    let spare = invite(&boss, "ali", Role::Viewer, true).unwrap();
    assert_eq!(code(join_with(&h, &reset, Some("Veli"), Some(NEW))), Code::Invalid);
    assert_eq!(code(join_with(&h, &reset, None, None)), Code::PasswordRequired);
    let r = join_with(&h, &reset, None, Some(NEW)).unwrap();
    assert_eq!((r.user.name.as_str(), r.user.role), ("Ali", Role::Member));
    for old in [&ali, &h.client(Some(&second.token))] {
        assert_eq!(code(me(old)), Code::Unauthorized, "a reset signs every other computer out");
    }
    let anon = h.client(None);
    assert_eq!(code(anon.login("Ali", PASSWORD)), Code::BadLogin);
    anon.login("Ali", NEW).unwrap();
    assert_eq!(code(join_with(&h, &spare, None, Some(PASSWORD))), Code::Unauthorized, "one reset ends the others");
    // The admin's own account with the role an invite has by default.
    let r = join_with(&h, &invite(&boss, "Boss", Role::Member, true).unwrap(), None, Some(NEW)).unwrap();
    assert_eq!(r.user.role, Role::Admin);
}

#[test]
fn changing_a_password_needs_the_old_one_and_ends_the_other_sessions() {
    let h = Harness::new();
    let ali = h.join("Ali", Role::Viewer);
    let anon = h.client(None);
    let laptop = h.client(Some(&anon.login("Ali", PASSWORD).unwrap().token));
    assert_eq!(code(change(&ali, None, NEW)), Code::PasswordRequired);
    assert_eq!(code(change(&ali, Some("not it at all"), NEW)), Code::BadLogin);
    assert_eq!(code(change(&ali, Some(PASSWORD), "12345678")), Code::Invalid);
    assert_eq!(code(change(&anon, Some(PASSWORD), NEW)), Code::Unauthorized);
    me(&laptop).unwrap();
    change(&ali, Some(PASSWORD), NEW).unwrap();
    me(&ali).unwrap();
    assert_eq!(code(me(&laptop)), Code::Unauthorized);
    assert_eq!(code(anon.login("Ali", PASSWORD)), Code::BadLogin);
    anon.login("Ali", NEW).unwrap();
}

#[test]
fn the_owner_of_the_data_resets_a_password_while_the_server_runs() {
    let h = Harness::new();
    let boss = h.join("Boss", Role::Admin);
    let set = |name: &str, p: &str| ambar_server::reset_password(&h.data(), name, &Secret(p.into()));
    assert_eq!(set("Nobody", NEW).unwrap_err().code, Code::NotFound);
    assert_eq!(set("Boss", "boss").unwrap_err().code, Code::Invalid);
    me(&boss).unwrap();
    set("boss", NEW).unwrap();
    assert_eq!(code(me(&boss)), Code::Unauthorized);
    h.client(None).login("Boss", NEW).unwrap();
    assert_eq!(ambar_server::reset_password(h.dir.path(), "Boss", &Secret(NEW.into())).unwrap_err().code, Code::NotFound);
}

#[test]
fn sessions_are_listed_and_ended() {
    let h = Harness::new();
    let boss = h.join("Boss", Role::Admin);
    let ali = h.join("Ali", Role::Member);
    let laptop = h.client(Some(&h.client(None).login("Ali", PASSWORD).unwrap().token));
    let list = |api: &Api, q: &str| api.get::<Vec<SessionInfo>>(&format!("/v1/sessions{q}"));
    let mine = list(&ali, "").unwrap();
    assert_eq!(mine.len(), 2);
    assert_eq!(mine.iter().filter(|s| s.current).count(), 1);
    assert_eq!(mine.iter().find(|s| s.current).unwrap().device, "test-pc");
    let other = mine.iter().find(|s| !s.current).unwrap();
    assert_eq!((other.user.as_str(), other.device.as_str()), ("Ali", "other-pc"));
    assert_eq!(code(list(&ali, "?all=1")), Code::Forbidden);
    let all = list(&boss, "?all=1").unwrap();
    assert_eq!((all.len(), list(&boss, "").unwrap().len()), (3, 1));
    let bosses = all.iter().find(|s| s.user == "Boss").unwrap();

    // Other people's sessions do not exist for a member; the public id is no token.
    assert_eq!(ali.delete(&format!("/v1/sessions/{}", bosses.id)).unwrap_err().code, Code::NotFound);
    assert_eq!(code(me(&h.client(Some(&bosses.id)))), Code::Unauthorized);
    ali.delete(&format!("/v1/sessions/{}", other.id)).unwrap();
    assert_eq!(code(me(&laptop)), Code::Unauthorized);
    ali.delete("/v1/sessions/current").unwrap();
    assert_eq!(code(me(&ali)), Code::Unauthorized);
    assert_eq!(ali.delete("/v1/sessions/current").unwrap_err().code, Code::Unauthorized);
    h.client(None).login("Ali", PASSWORD).unwrap();
    let theirs = list(&boss, "?all=1").unwrap().into_iter().find(|s| s.user == "Ali").unwrap();
    boss.delete(&format!("/v1/sessions/{}", theirs.id)).unwrap();
    assert_eq!(list(&boss, "?all=1").unwrap().len(), 1);
}

#[test]
fn sessions_expire_and_use_extends_only_remembered_ones() {
    let h = Harness::new();
    h.join("Ali", Role::Member);
    let c = db(&h);
    let now = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let start = |remember: bool| {
        let req = LoginRequest {
            user: "Ali".into(),
            password: Secret(PASSWORD.into()),
            remember,
            device: format!("{remember}"),
            protocol: PROTOCOL_VERSION,
        };
        let r: JoinReply = h.client(None).post("/v1/login", &req).unwrap();
        (h.client(Some(&r.token)), blake3::hash(r.token.as_bytes()).as_bytes().to_vec())
    };
    let row = |hash: &[u8]| -> Option<(i64, i64)> {
        c.query_row("SELECT last_seen, expires FROM tokens WHERE hash = ?1", [hash], |r| Ok((r.get(0)?, r.get(1)?))).ok()
    };
    let age = |hash: &[u8], last_seen: i64, expires: i64| {
        c.execute("UPDATE tokens SET last_seen = ?2, expires = ?3 WHERE hash = ?1", rusqlite::params![hash, last_seen, expires]).unwrap();
    };
    // The write happens beside the reply.
    let settled = |hash: &[u8], from: (i64, i64)| {
        for _ in 0..100 {
            if row(hash) != Some(from) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        row(hash).unwrap()
    };

    let (api, hash) = start(true);
    assert!((row(&hash).unwrap().1 - now() - 30 * 86_400).abs() < 10);
    // Used within the last hour: no write.
    let recent = (now() - 3000, now() + 500);
    age(&hash, recent.0, recent.1);
    me(&api).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(row(&hash), Some(recent));
    // Longer ago: extended.
    let old = (now() - 4000, now() + 500);
    age(&hash, old.0, old.1);
    me(&api).unwrap();
    let (seen, expires) = settled(&hash, old);
    assert!((seen - now()).abs() < 10 && (expires - now() - 30 * 86_400).abs() < 10);

    let (api, hash) = start(false);
    assert!((row(&hash).unwrap().1 - now() - 12 * 3600).abs() < 10);
    let old = (now() - 4000, now() + 500);
    age(&hash, old.0, old.1);
    me(&api).unwrap();
    let (seen, expires) = settled(&hash, old);
    assert!((seen - now()).abs() < 10);
    assert_eq!(expires, old.1, "not extended");

    age(&hash, now() - 10, now() - 1);
    let e = me(&api).unwrap_err();
    assert_eq!(e.code, Code::Unauthorized);
    assert!(e.hint.unwrap().contains("ambar login"));
    assert_eq!(row(&hash), None, "deleted on sight");
}

#[test]
fn roles_change_at_once_and_one_admin_remains() {
    let h = Harness::new();
    let ann = h.join("Ann", Role::Admin);
    let ben = h.join("Ben", Role::Member);
    let set = |api: &Api, name: &str, role| api.post::<_, UserInfo>(&format!("/v1/users/{name}/role"), &RoleRequest { role });
    assert_eq!(code(set(&ben, "Ben", Role::Admin)), Code::Forbidden);
    assert_eq!(code(set(&ann, "Ann", Role::Member)), Code::Invalid);
    assert_eq!(set(&ann, "ben", Role::Admin).unwrap().role, Role::Admin);
    assert_eq!(me(&ben).unwrap().role, Role::Admin);
    // An invite from before, with the old role, is gone.
    let inv = invite(&ann, "Ben", Role::Admin, false).unwrap();
    set(&ann, "Ben", Role::Viewer).unwrap();
    assert_eq!(code(join_with(&h, &inv, None, Some(PASSWORD))), Code::Unauthorized);

    // Two admins going for each other, and for themselves, at the same moment.
    let revoke = |api: &Api, name: &str| api.post::<_, serde_json::Value>(&format!("/v1/users/{name}/revoke"), &()).map(drop);
    for round in 0..20 {
        let (admin, other, name) = match me(&ann) {
            Ok(u) if u.role == Role::Admin => (&ann, &ben, "Ben"),
            _ => (&ben, &ann, "Ann"),
        };
        set(admin, name, Role::Admin).unwrap();
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|sc| {
            for (api, target) in match round % 2 {
                0 => [(admin, "Ann"), (other, "Ben")],
                _ => [(&ann, "Ben"), (&ben, "Ann")],
            } {
                let start = &start;
                sc.spawn(move || {
                    start.wait();
                    let _ = set(api, target, Role::Member);
                });
            }
        });
        let c = db(&h);
        let n: i64 = c.query_row("SELECT count(*) FROM users WHERE role = 'admin' AND disabled = 0", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1, "round {round}");
    }
    let (admin, other, name) = if me(&ann).unwrap().role == Role::Admin { (&ann, &ben, "Ben") } else { (&ben, &ann, "Ann") };
    set(admin, name, Role::Admin).unwrap();
    let own = me(admin).unwrap().name;
    std::thread::scope(|sc| {
        sc.spawn(|| revoke(admin, name));
        sc.spawn(|| revoke(other, &own));
    });
    let n: i64 = db(&h).query_row("SELECT count(*) FROM users WHERE role = 'admin' AND disabled = 0", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1);
}

#[test]
fn guessing_is_limited_per_address_and_open_sessions_never_notice() {
    let h = Harness::new();
    let boss = h.join("Boss", Role::Admin);
    let inv = invite(&boss, "Ali", Role::Member, false).unwrap();
    let anon = h.client(None);
    // All at once: ten are looked at, whatever the timing. Joins and sign-ins share the count.
    let codes: Vec<Code> = std::thread::scope(|sc| {
        let threads: Vec<_> = (0..30)
            .map(|i| {
                let (anon, h) = (&anon, &h);
                sc.spawn(
                    move || if i % 3 == 0 { code(join_with(h, "no such code", None, Some(NEW))) } else { code(anon.login("Boss", NEW)) },
                )
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let limited = codes.iter().filter(|c| **c == Code::RateLimited).count();
    assert_eq!(limited, 20, "{codes:?}");
    assert_eq!(code(anon.login("Boss", PASSWORD)), Code::RateLimited);
    assert_eq!(code(join_with(&h, &inv, None, Some(NEW))), Code::RateLimited);
    me(&boss).unwrap();
    // A stolen session is no way around it.
    assert_eq!(code(change(&boss, Some("a guess at it"), NEW)), Code::RateLimited);
    if cfg!(not(target_os = "macos")) {
        anon.at_address(Ipv4Addr::new(127, 0, 0, 2)).login("Boss", PASSWORD).unwrap();
    }
}

/// A hundred wrong passwords from many places slow the account down for new places only.
#[test]
#[cfg(not(target_os = "macos"))]
fn strangers_cannot_lock_an_account() {
    let h = Harness::new();
    h.join("Boss", Role::Admin);
    let at = |n: u8| h.client(None).at_address(Ipv4Addr::new(127, 0, 1, n));
    at(200).login("Boss", PASSWORD).unwrap();
    std::thread::scope(|sc| {
        for n in 1..=10 {
            let api = at(n);
            sc.spawn(move || {
                for _ in 0..10 {
                    assert_eq!(code(api.login("boss", NEW)), Code::BadLogin);
                }
            });
        }
    });
    // Three newcomers at once: one a second, and the right password still gets in.
    let started = Instant::now();
    std::thread::scope(|sc| {
        for n in 101..=103 {
            let api = at(n);
            sc.spawn(move || api.login("Boss", PASSWORD).unwrap());
        }
    });
    assert!(started.elapsed() >= Duration::from_millis(1990), "{:?}", started.elapsed());
    // A place the owner has used before does not wait in that queue, even while it is long.
    std::thread::scope(|sc| {
        for n in 110..=115 {
            let api = at(n);
            sc.spawn(move || code(api.login("Boss", NEW)));
        }
        std::thread::sleep(Duration::from_millis(300));
        let started = Instant::now();
        at(200).login("Boss", PASSWORD).unwrap();
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
    });
}
