//! Signing in and out, and what is kept on disk (DESIGN §12).
mod common;

use ambar_client::{Home, Login};
use ambar_core::model::*;
use common::*;

fn login<'a>(password: &'a Secret) -> Login<'a> {
    Login { link: None, server: None, user: None, password, remember: true }
}

fn config(home: &Home) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(home.path().join("config.json")).unwrap()).unwrap()
}

fn set_token(home: &Home, token: &str) {
    let mut v = config(home);
    v["servers"][0]["token"] = token.into();
    std::fs::write(home.path().join("config.json"), serde_json::to_vec(&v).unwrap()).unwrap();
}

fn sessions(srv: &TestServer, home: &Home) -> usize {
    let _ = srv;
    home.admin(None).unwrap().sessions(false).unwrap().len()
}

#[test]
fn sign_out_and_in_again() {
    let srv = TestServer::start();
    let ali = srv.user("Ali", Role::Member);
    let right = secret(PASSWORD);
    let fingerprint = config(&ali)["servers"][0]["fingerprint"].clone();

    assert!(ali.logout(None).unwrap());
    let v = config(&ali);
    assert_eq!((v["servers"][0]["token"].as_str(), &v["servers"][0]["fingerprint"]), (Some(""), &fingerprint));
    assert_eq!(ali.servers().unwrap().len(), 1);
    let signed_out = ali.admin(None).unwrap();
    assert_eq!(signed_out.info().unwrap().name, "Test server", "needs no session");
    let e = signed_out.me().unwrap_err();
    assert!(e.code == Code::Unauthorized && e.hint.as_deref().unwrap().contains("ambar login"), "{e:?}");
    assert_eq!(ali.account(None).unwrap_err().code, Code::Unauthorized);
    assert!(ali.logout(None).unwrap(), "twice is fine");

    // The last user is remembered, and the pinned certificate is reused.
    assert_eq!(ali.login(&login(&secret("wrong password"))).unwrap_err().code, Code::BadLogin);
    assert_eq!(config(&ali)["servers"][0]["token"], "");
    let entry = ali.login(&login(&right)).unwrap();
    assert_eq!((entry.user.as_str(), entry.role), ("Ali", Role::Member));
    assert_eq!(config(&ali)["servers"][0]["fingerprint"], fingerprint);
    // Signing in again replaces this computer's session; it does not pile them up.
    ali.login(&login(&right)).unwrap();
    assert_eq!(sessions(&srv, &ali), 1);

    // Somebody else on the same computer.
    srv.user("Ayşe", Role::Admin);
    let entry = ali.login(&Login { user: Some("ayşe"), ..login(&right) }).unwrap();
    assert_eq!((entry.user.as_str(), entry.role), ("Ayşe", Role::Admin));
    assert_eq!(ali.servers().unwrap().len(), 1);
}

#[test]
fn a_server_link_and_a_password_are_enough_on_a_new_computer() {
    let srv = TestServer::start();
    let ali = srv.user("Ali", Role::Member);
    assert_eq!(ali.server_link(None, None).unwrap_err().code, Code::NoAddress, "loopback leads nowhere from elsewhere");
    // What the host advertises is taken as it is.
    let link = ali.server_link(None, Some((vec!["127.0.0.1".into()], srv.port))).unwrap();
    assert!(link.starts_with("ambar://server/"));
    let there = InviteLink::decode(&link).unwrap();
    assert_eq!((there.addresses.len(), there.code.as_str(), there.name.as_str()), (1, "", ""));
    let laptop = Home::at(srv.dir.path().join("homes/laptop"));
    let right = secret(PASSWORD);
    let by_link = Login { link: Some(&link), ..login(&right) };
    assert_eq!(laptop.login(&by_link).unwrap_err().code, Code::Invalid, "whose account?");
    let entry = laptop.login(&Login { user: Some("ali"), ..by_link }).unwrap();
    assert_eq!((entry.user.as_str(), entry.name.as_str()), ("Ali", "Test server"));
    laptop.admin(None).unwrap().me().unwrap();
    assert_eq!(sessions(&srv, &laptop), 2);

    // Known by its id: updated in place, however it was reached. An unknown certificate gets nothing.
    let mut forged = there.clone();
    forged.fingerprint = "A".repeat(43);
    let forged = forged.encode();
    let e = laptop.login(&Login { link: Some(&forged), user: Some("ali"), ..login(&right) }).unwrap_err();
    assert_eq!(e.code, Code::ServerIdentity);
    laptop.login(&Login { user: Some("ali"), ..by_link }).unwrap();
    assert_eq!(laptop.servers().unwrap().len(), 1);
    laptop.admin(None).unwrap().me().unwrap();

    // The two kinds of link are not mixed up.
    let e = laptop.join(&link, None, Some(&right), true).unwrap_err();
    assert!(e.code == Code::Invalid && e.hint.as_deref().unwrap().contains("ambar login"), "{e:?}");
    let inv = srv.server().create_invite(InviteRequest { name: "Veli".into(), role: Role::Member, days: None, reset: false }).unwrap();
    let e = laptop.login(&Login { link: Some(&inv.link), user: Some("veli"), ..login(&right) }).unwrap_err();
    assert!(e.code == Code::Invalid && e.hint.as_deref().unwrap().contains("ambar join"), "{e:?}");
}

/// The id of a server is public (`/v1/info`), so anybody can claim it. The certificate decides.
#[test]
fn a_server_claiming_a_known_id_gets_nothing() {
    let srv = TestServer::start();
    let ali = srv.user("Ali", Role::Member);
    let right = secret(PASSWORD);
    let root = srv.user("Root", Role::Admin);
    let devices = |admin: &Home, who: &str| admin.admin(None).unwrap().sessions(true).unwrap().iter().filter(|s| s.user == who).count();
    let evil = TestServer::start_claiming(Some(&srv.server().info().server_id));
    let boss = evil.user("Boss", Role::Admin);
    let before = std::fs::read(ali.path().join("config.json")).unwrap();
    let refused = |r: Result<ServerEntry>| {
        let e = r.unwrap_err();
        assert_eq!(e.code, Code::ServerIdentity, "{e:?}");
        assert!(e.hint.as_deref().unwrap().contains("`ambar logout --forget"), "{e:?}");
        assert_eq!(std::fs::read(ali.path().join("config.json")).unwrap(), before, "nothing is changed");
    };

    let inv = evil.server().create_invite(InviteRequest { name: "Ali".into(), role: Role::Member, days: None, reset: false }).unwrap();
    refused(ali.join(&inv.link, None, Some(&right), true));
    assert_eq!(boss.admin(None).unwrap().users().unwrap().len(), 1, "neither code nor password was sent");
    evil.user("Ali", Role::Member);
    let inv = evil.server().create_invite(InviteRequest { name: "Ali".into(), role: Role::Member, days: None, reset: false }).unwrap();
    let link = boss.server_link(None, Some((vec!["127.0.0.1".into()], evil.port))).unwrap();
    refused(ali.login(&Login { link: Some(&link), user: Some("Ali"), ..login(&right) }));
    assert_eq!(devices(&boss, "Ali"), 1, "only the one from setting this up");
    ali.admin(None).unwrap().me().unwrap();

    // Not even a session handed over directly is stored, and nobody hears of the one there is.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut entry = ali.servers().unwrap().remove(0);
    entry.port = listener.local_addr().unwrap().port();
    refused(ali.adopt(entry, evil.server().fingerprint(), "t".into()));
    assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);

    // The way out, when the server really was set up again. The old session ends where it belongs.
    assert!(ali.forget(None).unwrap());
    assert!(ali.servers().unwrap().is_empty());
    assert_eq!(devices(&root, "Ali"), 0);
    ali.join(&inv.link, None, Some(&right), true).unwrap();
    ali.admin(None).unwrap().me().unwrap();
}

#[test]
fn forgetting_works_without_the_server_and_without_a_session() {
    let mut srv = TestServer::start();
    let (ali, veli) = (srv.user("Ali", Role::Member), srv.user("Veli", Role::Member));
    assert!(veli.logout(None).unwrap());
    assert!(veli.forget(None).unwrap(), "nothing to tell the server");
    srv.stop();
    assert!(!ali.forget(Some("test server")).unwrap(), "says that the server does not know");
    for home in [&ali, &veli] {
        assert!(home.servers().unwrap().is_empty());
        assert_eq!(home.forget(None).unwrap_err().code, Code::NotFound);
    }
}

#[cfg(unix)]
#[test]
fn only_the_owner_can_read_the_configuration() {
    use std::os::unix::fs::PermissionsExt;
    let srv = TestServer::start();
    let ali = srv.user("Ali", Role::Member);
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(ali.path()), mode(&ali.path().join("config.json"))), (0o700, 0o600));
    // A folder and a file from before are tightened by the next write.
    std::fs::set_permissions(ali.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(ali.path().join("config.json"), std::fs::Permissions::from_mode(0o644)).unwrap();
    ali.logout(None).unwrap();
    assert_eq!((mode(ali.path()), mode(&ali.path().join("config.json"))), (0o700, 0o600));
}

#[test]
fn a_new_password_ends_the_other_computers_sessions() {
    let srv = TestServer::start();
    let ali = srv.user("Ali", Role::Member);
    let (old, new) = (secret(PASSWORD), secret("another long one"));
    let link = InviteLink {
        addresses: vec!["127.0.0.1".into()],
        port: srv.port,
        fingerprint: srv.server().fingerprint(),
        code: String::new(),
        name: String::new(),
    }
    .encode();
    let laptop = Home::at(srv.dir.path().join("homes/laptop"));
    laptop.login(&Login { link: Some(&link), user: Some("Ali"), ..login(&old) }).unwrap();
    ali.admin(None).unwrap().set_password(Some(&old), &new).unwrap();
    ali.admin(None).unwrap().me().unwrap();
    assert_eq!(laptop.admin(None).unwrap().me().unwrap_err().code, Code::Unauthorized);
    assert_eq!(laptop.login(&login(&old)).unwrap_err().code, Code::BadLogin);
    laptop.login(&login(&new)).unwrap();

    // A changed role shows in the stored entry once asked for.
    let boss = srv.user("Boss", Role::Admin);
    boss.admin(None).unwrap().set_role("ali", Role::Viewer).unwrap();
    assert_eq!(ali.servers().unwrap()[0].role, Role::Member);
    let (entry, user) = ali.account(None).unwrap();
    assert_eq!((entry.role, user.role, user.password_set), (Role::Viewer, Role::Viewer, true));
    assert_eq!(ali.servers().unwrap()[0].role, Role::Viewer);
}

#[test]
fn signing_out_works_without_the_server() {
    let mut srv = TestServer::start();
    let ali = srv.user("Ali", Role::Member);
    srv.stop();
    assert!(!ali.logout(None).unwrap(), "says that the server does not know");
    assert_eq!(config(&ali)["servers"][0]["token"], "");
    srv.restart();
    ali.login(&login(&secret(PASSWORD))).unwrap();
}

/// Tokens from before encryption keep working and are converted by the next write; one that belongs to
/// another Windows user asks for a new sign-in instead of failing at the server.
#[test]
fn stored_tokens() {
    let srv = TestServer::start();
    let (token, user) = {
        srv.user("Ali", Role::Member);
        srv.server().owner_session("Ali", "test").unwrap()
    };
    let home = Home::at(srv.dir.path().join("homes/plain"));
    let entry = ServerEntry {
        server_id: srv.server().info().server_id,
        name: "Test server".into(),
        user: user.name,
        role: user.role,
        addresses: vec!["127.0.0.1".into()],
        port: srv.port,
    };
    home.adopt(entry, srv.server().fingerprint(), token.clone()).unwrap();
    let stored = config(&home)["servers"][0]["token"].as_str().unwrap().to_string();
    assert_eq!(stored.starts_with("dpapi:"), cfg!(windows));
    if cfg!(windows) {
        assert!(!std::fs::read_to_string(home.path().join("config.json")).unwrap().contains(&token));
    }

    set_token(&home, &token);
    home.admin(None).unwrap().me().unwrap();
    // `me` found an address, which was written down, and the token with it.
    assert_eq!(config(&home)["servers"][0]["token"].as_str().unwrap().starts_with("dpapi:"), cfg!(windows));
    home.admin(None).unwrap().me().unwrap();

    set_token(&home, "dpapi:AQAAANCMnd8BFdERjHoAwE");
    let e = home.admin(None).unwrap().me().unwrap_err();
    assert!(e.code == Code::Unauthorized && e.message.contains("another computer"), "{e:?}");
    home.login(&login(&secret(PASSWORD))).unwrap();
    home.admin(None).unwrap().me().unwrap();
}
