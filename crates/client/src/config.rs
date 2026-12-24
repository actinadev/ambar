//! `<home>/config.json`: joined servers (with their tokens) and known workspaces. Tokens never go
//! into a workspace. The file is `0600` in a `0700` folder on Unix, holds tokens encrypted on Windows (see `protect`), and
//! is changed under `<home>/config.lock`.

use crate::remote::{Auth, parse_fingerprint};
use crate::{Home, KnownWorkspace, Login, Remote};
use crate::{fsx, protect};
use ambar_core::model::*;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Config {
    #[serde(default)]
    pub servers: Vec<ServerConfig>,
    #[serde(default)]
    pub workspaces: Vec<KnownWorkspace>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ServerConfig {
    #[serde(flatten)]
    pub entry: ServerEntry,
    pub fingerprint: String,
    /// As stored, see `protect`. Empty: signed out.
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub last_address: Option<String>,
}

impl ServerConfig {
    /// Without a usable session it still connects, for signing in and `/v1/info`.
    pub fn remote(&self, home: &Home) -> Result<Remote> {
        let auth = match protect::open(&self.token) {
            Some(t) if !t.is_empty() => Auth::Token(t),
            _ => Auth::SignedOut(protect::signed_out(&self.entry.name, &self.token)),
        };
        Remote::connect(
            self.entry.addresses.clone(),
            self.entry.port,
            &self.fingerprint,
            auth,
            &self.entry.name,
            &self.entry.server_id,
            self.last_address.clone(),
            Some(home.clone()),
        )
    }
}

fn path(home: &Home) -> std::path::PathBuf {
    home.path().join("config.json")
}

pub(crate) fn load(home: &Home) -> Result<Config> {
    match fs::read(path(home)) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| {
            AmbarError::new(Code::Corrupt, format!("{} is damaged: {e}", path(home).display()))
                .hint("Fix or delete the file, then join your servers again with `ambar join <link>`.")
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(e.into()),
    }
}

/// Read-modify-write under the home's lock file.
pub(crate) fn update<T>(home: &Home, f: impl FnOnce(&mut Config) -> Result<T>) -> Result<T> {
    private_dir(home.path())?;
    let lock = fs::OpenOptions::new().create(true).truncate(false).write(true).open(home.path().join("config.lock"))?;
    lock.lock()?;
    let mut cfg = load(home)?;
    let out = f(&mut cfg)?;
    for s in &mut cfg.servers {
        s.token = protect::seal(&s.token);
    }
    save(home, &cfg)?;
    Ok(out)
}

fn save(home: &Home, cfg: &Config) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(cfg).map_err(AmbarError::internal)?;
    Ok(fsx::write_private(&path(home), &bytes)?)
}

/// Creates the home before anything is written into it; on Unix only its owner may enter.
fn private_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        if let Some(parent) = dir.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        // One that was there before. Where that cannot be changed, the files are still private.
        if fs::metadata(dir)?.permissions().mode() & 0o077 != 0
            && let Err(e) = fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
        {
            tracing::warn!("{} stays readable for others: {e}", dir.display());
        }
        Ok(())
    }
    #[cfg(not(unix))]
    fs::create_dir_all(dir)
}

/// A connection that is not signed in, to the place a link names.
fn connect(link: &InviteLink) -> Result<Remote> {
    Remote::connect(link.addresses.clone(), link.port, &link.fingerprint, Auth::None, "the host", "", None, None)
}

fn same_certificate(a: &str, b: &str) -> bool {
    matches!((parse_fingerprint(a), parse_fingerprint(b)), (Ok(a), Ok(b)) if a == b)
}

/// Every server tells its id to anybody, so only the certificate says who it is: the pinned one is
/// never replaced on the way of joining or signing in.
fn check_pinned(known: &ServerConfig, fingerprint: &str) -> Result<()> {
    if same_certificate(&known.fingerprint, fingerprint) {
        return Ok(());
    }
    let name = &known.entry.name;
    Err(AmbarError::new(
        Code::ServerIdentity,
        format!(
            "This link leads to a server that calls itself {name}, but its certificate is not the one this computer knows from {name}."
        ),
    )
    .hint(format!(
        "Somebody may be pretending to be {name}: do not continue. Only if its admin confirms that the server was set up again, run \
         `ambar logout --forget --server {name:?}` and use the link again."
    )))
}

/// Before a code or a password goes to the place a link names.
fn check_link(home: &Home, remote: &Remote, fingerprint: &str) -> Result<()> {
    let known = load(home)?.servers;
    if known.iter().all(|s| same_certificate(&s.fingerprint, fingerprint)) {
        return Ok(());
    }
    let id = remote.info()?.server_id;
    known.iter().find(|s| s.entry.server_id == id).map_or(Ok(()), |s| check_pinned(s, fingerprint))
}

fn text(s: Option<&str>) -> Option<String> {
    s.map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}

pub(crate) fn join(home: &Home, link: &str, name: Option<&str>, password: Option<&Secret>, remember: bool) -> Result<ServerEntry> {
    let invite = InviteLink::decode(link)?;
    if invite.code.is_empty() {
        return Err(AmbarError::invalid("This is a server link, not an invite: it is for signing in to an account you have already.")
            .hint("Run `ambar login <link>`, or ask the server's admin for an invite."));
    }
    let remote = connect(&invite)?;
    check_link(home, &remote, &invite.fingerprint)?;
    let reply = remote.join(&JoinRequest {
        code: invite.code.clone(),
        name: text(name),
        device: fsx::hostname(),
        protocol: PROTOCOL_VERSION,
        password: password.cloned(),
        remember,
    })?;
    signed_in(home, &remote, invite.addresses, invite.port, invite.fingerprint, reply)
}

pub(crate) fn login(home: &Home, l: &Login) -> Result<ServerEntry> {
    let (remote, addresses, port, fingerprint, last_user) = match text(l.link) {
        Some(link) => {
            let link = InviteLink::decode(&link)?;
            if !link.code.is_empty() {
                return Err(AmbarError::invalid("This is an invite, which makes a new account or adds this computer to one.")
                    .hint("Run `ambar join <link>`."));
            }
            let remote = connect(&link)?;
            check_link(home, &remote, &link.fingerprint)?;
            (remote, link.addresses, link.port, link.fingerprint, link.name)
        }
        None => {
            let s = find(home, l.server)?;
            (s.remote(home)?, s.entry.addresses, s.entry.port, s.fingerprint, s.entry.user)
        }
    };
    let user = text(l.user)
        .or(text(Some(&last_user)))
        .ok_or_else(|| AmbarError::invalid("Your user name on this server is needed.").hint("Run `ambar login <link> --user <name>`."))?;
    let reply = remote.login(&LoginRequest {
        user,
        password: l.password.clone(),
        remember: l.remember,
        device: fsx::hostname(),
        protocol: PROTOCOL_VERSION,
    })?;
    signed_in(home, &remote, addresses, port, fingerprint, reply)
}

fn signed_in(
    home: &Home,
    remote: &Remote,
    addresses: Vec<String>,
    port: u16,
    fingerprint: String,
    reply: JoinReply,
) -> Result<ServerEntry> {
    let entry = ServerEntry {
        server_id: reply.server.server_id,
        name: reply.server.name,
        user: reply.user.name,
        role: reply.user.role,
        addresses,
        port,
    };
    store(home, entry, fingerprint, reply.token, remote.address())
}

/// Stores a new session: in place for a server this computer knows, so there is one entry per server.
/// The session it replaces is ended. Refused for a known id with another certificate.
pub(crate) fn store(
    home: &Home,
    mut entry: ServerEntry,
    fingerprint: String,
    token: String,
    last_address: Option<String>,
) -> Result<ServerEntry> {
    let old = update(home, |cfg| {
        let known = cfg.servers.iter().position(|s| s.entry.server_id == entry.server_id);
        if let Some(i) = known {
            check_pinned(&cfg.servers[i], &fingerprint)?;
            // The computer that runs the server keeps reaching it without a network.
            let own = cfg.servers[i].entry.addresses.iter().filter(|a| is_loopback(a) && !entry.addresses.contains(a));
            let mut all: Vec<String> = own.cloned().collect();
            all.append(&mut entry.addresses);
            entry.addresses = all;
        }
        let new = ServerConfig { entry: entry.clone(), fingerprint, token: token.clone(), last_address };
        Ok(match known {
            Some(i) => {
                let old = std::mem::replace(&mut cfg.servers[i], new.clone());
                // Reached the new way: the old one may lead nowhere.
                Some(ServerConfig { token: old.token, ..new })
            }
            None => {
                cfg.servers.push(new);
                None
            }
        })
    })?;
    if let Some(old) = old.filter(|o| !o.token.is_empty() && protect::open(&o.token).is_some_and(|t| t != token))
        && let Err(e) = old.remote(home).and_then(|r| r.end_session("current"))
    {
        tracing::debug!("the replaced session was not ended: {}", e.message);
    }
    Ok(entry)
}

fn is_loopback(a: &str) -> bool {
    a.eq_ignore_ascii_case("localhost") || a.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

pub(crate) fn logout(home: &Home, server: Option<&str>) -> Result<bool> {
    let sc = find(home, server)?;
    let told = end_current(home, &sc);
    update(home, |cfg| {
        // Unless somebody signed in again meanwhile.
        if let Some(s) = cfg.servers.iter_mut().find(|s| s.entry.server_id == sc.entry.server_id && protect::same(&s.token, &sc.token)) {
            s.token.clear();
        }
        Ok(())
    })?;
    Ok(told)
}

/// Ends this computer's session. False: the server could not be told.
fn end_current(home: &Home, sc: &ServerConfig) -> bool {
    match protect::open(&sc.token).filter(|t| !t.is_empty()) {
        // Nothing this computer could end.
        None => true,
        Some(_) => match sc.remote(home).and_then(|r| r.end_session("current")) {
            Ok(()) => true,
            // Ended already, or a server that does not know the request.
            Err(e) => matches!(e.code, Code::Unauthorized),
        },
    }
}

pub(crate) fn forget(home: &Home, server: Option<&str>) -> Result<bool> {
    let sc = find(home, server)?;
    let told = end_current(home, &sc);
    update(home, |cfg| {
        cfg.servers.retain(|s| s.entry.server_id != sc.entry.server_id);
        Ok(())
    })?;
    Ok(told)
}

pub(crate) fn account(home: &Home, server: Option<&str>) -> Result<(ServerEntry, UserInfo)> {
    let mut sc = find(home, server)?;
    let user = sc.remote(home)?.me()?;
    if sc.entry.role != user.role || sc.entry.user != user.name {
        (sc.entry.role, sc.entry.user) = (user.role, user.name.clone());
        update(home, |cfg| {
            if let Some(s) = cfg.servers.iter_mut().find(|s| s.entry.server_id == sc.entry.server_id) {
                (s.entry.role, s.entry.user) = (user.role, user.name.clone());
            }
            Ok(())
        })?;
    }
    Ok((sc.entry, user))
}

pub(crate) fn server_link(home: &Home, server: Option<&str>, at: Option<(Vec<String>, u16)>) -> Result<String> {
    let sc = find(home, server)?;
    let (addresses, port) = at.unwrap_or_else(|| {
        // The computer that runs the server reaches it in a way nobody else can.
        (sc.entry.addresses.into_iter().filter(|a| !is_loopback(a)).collect(), sc.entry.port)
    });
    if addresses.is_empty() {
        return Err(AmbarError::new(Code::NoAddress, format!("{} has no address other computers can reach yet.", sc.entry.name))
            .hint("Connect Tailscale on the computer that runs the server, or restart it with `ambar host --lan`."));
    }
    Ok(InviteLink { addresses, port, fingerprint: sc.fingerprint, code: String::new(), name: String::new() }.encode())
}

pub(crate) fn servers(home: &Home) -> Result<Vec<ServerEntry>> {
    Ok(load(home)?.servers.into_iter().map(|s| s.entry).collect())
}

pub(crate) fn find(home: &Home, server: Option<&str>) -> Result<ServerConfig> {
    let cfg = load(home)?;
    let list = || cfg.servers.iter().map(|s| s.entry.name.as_str()).collect::<Vec<_>>().join(", ");
    match server.map(str::trim).filter(|s| !s.is_empty()) {
        Some(want) => cfg
            .servers
            .iter()
            .find(|s| s.entry.server_id == want)
            .or_else(|| cfg.servers.iter().find(|s| s.entry.name.eq_ignore_ascii_case(want)))
            .cloned()
            .ok_or_else(|| {
                AmbarError::new(Code::NotFound, format!("This computer has not joined a server called {want:?}.")).hint(
                    if cfg.servers.is_empty() {
                        "Ask for an invite and run `ambar join <link>`.".to_string()
                    } else {
                        format!("Joined servers: {}. Pass one of them with --server NAME.", list())
                    },
                )
            }),
        None => match cfg.servers.len() {
            0 => Err(AmbarError::new(Code::NotFound, "This computer has not joined any server yet.")
                .hint("Ask for an invite and run `ambar join <link>`, or start your own with `ambar host`.")),
            1 => Ok(cfg.servers[0].clone()),
            _ => Err(AmbarError::invalid(format!("This computer has joined several servers: {}.", list()))
                .hint("Choose one with --server NAME.")),
        },
    }
}

pub(crate) fn find_id(home: &Home, server_id: &str) -> Result<ServerConfig> {
    let cfg = load(home)?;
    cfg.servers.into_iter().find(|s| s.entry.server_id == server_id).ok_or_else(|| {
        AmbarError::new(Code::NotFound, "This workspace belongs to a server this computer has not joined (or has left).")
            .hint("Ask the server's admin for an invite and run `ambar join <link>`.")
    })
}

pub(crate) fn remote(home: &Home, server: Option<&str>) -> Result<Remote> {
    find(home, server)?.remote(home)
}

pub(crate) fn remember_address(home: &Home, server_id: &str, addr: &str) {
    let _ = update(home, |cfg| {
        if let Some(s) = cfg.servers.iter_mut().find(|s| s.entry.server_id == server_id) {
            s.last_address = Some(addr.to_string());
        }
        Ok(())
    });
}

pub(crate) fn known_workspaces(home: &Home) -> Result<Vec<KnownWorkspace>> {
    Ok(load(home)?.workspaces.into_iter().filter(|w| Path::new(&w.root).join(".ambar").join("workspace.json").is_file()).collect())
}

pub(crate) fn register_workspace(home: &Home, w: KnownWorkspace) {
    let _ = update(home, |cfg| {
        cfg.workspaces.retain(|x| x.root != w.root);
        cfg.workspaces.push(w);
        Ok(())
    });
}
