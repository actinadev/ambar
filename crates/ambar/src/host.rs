//! `ambar host`: run a server from a data directory, used by the CLI and by the GUI (in-process).
//!
//! Listening (DESIGN §10): loopback always; Tailscale addresses when Tailscale is up; private LAN
//! addresses with `--lan`; everything with `--public`. Every 30 s the addresses are looked up again.
//! A change in what to advertise is applied in place; a change in what to listen on (Tailscale came
//! up, the LAN address changed) restarts the listeners gracefully, which takes well under a second.
//!
//! `<data>/host.json` holds the settings and is re-read on every check, so another process (the app
//! managing a host started at login) changes the mode by rewriting it. A running host describes itself
//! in `<data>/host-state.json` while it listens. One host at a time: see `DataLock`.

use crate::net::{self, Tailscale};
use ambar_core::model::ServerEntry;
use ambar_core::{AmbarError, Code, Result};
use ambar_server::Server;
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const RECHECK: Duration = Duration::from_secs(30);
/// A running host rewrites its state file every [`RECHECK`]; an older one belongs to a host that is gone.
pub const STATE_FRESH_SECS: i64 = 3 * 30;
const CONFIG: &str = "host.json";
const STATE: &str = "host-state.json";
/// In the client home: where this computer's server data lives, when not in the default place.
const REMEMBER: &str = "hosting.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Loopback + Tailscale (recommended).
    #[default]
    #[serde(rename = "tailscale", alias = "default")]
    #[value(name = "tailscale")]
    Default,
    /// + private LAN addresses.
    Lan,
    /// All interfaces (port forwarding).
    Public,
}

/// Persisted in `<data>/host.json` so later runs keep the choices.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostConfig {
    pub name: String,
    /// Admin user created on the first run for this computer.
    pub user: String,
    pub port: u16,
    #[serde(default)]
    pub mode: Mode,
    /// Extra addresses to advertise (a DNS name, a public IP…).
    #[serde(default)]
    pub extra: Vec<String>,
    /// Started from the app: the app starts it again when it opens.
    #[serde(default)]
    pub gui: bool,
    /// Unix seconds of the last successful backup (`ambar backup --to DIR`).
    #[serde(default)]
    pub last_backup: Option<i64>,
}

/// What a running host writes about itself for other processes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostState {
    pub pid: u32,
    pub port: u16,
    pub mode: Mode,
    pub addresses: Vec<String>,
    pub listen: Vec<SocketAddr>,
    pub updated: i64,
    /// Empty from early versions.
    #[serde(default)]
    pub version: String,
}

impl HostState {
    /// Whether another version of Ambar runs this server: until that one is quit, it serves with
    /// what it knows (early ones had no passwords).
    pub fn other_version(&self) -> bool {
        self.version != env!("CARGO_PKG_VERSION")
    }
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub fn read_state(data: &Path) -> Option<HostState> {
    serde_json::from_slice(&std::fs::read(data.join(STATE)).ok()?).ok()
}

/// Read-modify-write of `<data>/host.json`, so concurrent writers (a backup, the app, a running
/// host) keep each other's fields.
pub fn update_config(data: &Path, f: impl FnOnce(&mut HostConfig)) -> Result<HostConfig> {
    with_config_lock(data, || {
        let mut cfg =
            read_config(data).ok_or_else(|| AmbarError::new(Code::NotFound, format!("No host settings in {}.", data.display())))?;
        f(&mut cfg);
        write_json(&data.join(CONFIG), &cfg)?;
        Ok(cfg)
    })
}

/// Runs `f` holding an exclusive lock on `<data>/host.json.lock`, across processes.
fn with_config_lock<T>(data: &Path, f: impl FnOnce() -> Result<T>) -> Result<T> {
    use fs2::FileExt;
    std::fs::create_dir_all(data)?;
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(data.join("host.json.lock"))?;
    file.lock_exclusive()?;
    let r = f();
    let _ = FileExt::unlock(&file);
    r
}

/// Writes through a temporary file with a name of its own, then renames it into place, so readers
/// never see half a file and two writers never share a temporary.
fn write_json<T: Serialize>(path: &Path, v: &T) -> Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.{}.{}.tmp", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
    std::fs::write(&tmp, serde_json::to_vec_pretty(v)?)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    Ok(())
}

/// The data directory this computer hosts from: the remembered one, else the default.
pub fn hosted_data_dir() -> PathBuf {
    let remembered = std::fs::read(ambar_client::home().join(REMEMBER))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["data"].as_str().map(PathBuf::from));
    remembered.unwrap_or_else(crate::ops::default_data_dir)
}

fn remember_data_dir(data: &Path) {
    let home = ambar_client::home();
    let _ = std::fs::create_dir_all(&home);
    let _ = write_json(&home.join(REMEMBER), &serde_json::json!({"data": data}));
}

#[derive(Debug, Clone, Default)]
pub struct HostOptions {
    pub data: Option<PathBuf>,
    pub name: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub mode: Option<Mode>,
    pub extra: Option<Vec<String>>,
    /// The admin account's password, when it is created (DESIGN §12).
    pub password: Option<ambar_core::model::Secret>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HostSummary {
    pub data: PathBuf,
    pub name: String,
    pub user: String,
    pub port: u16,
    pub mode: Mode,
    /// Advertised to invitees, best first.
    pub addresses: Vec<String>,
    pub listen: Vec<SocketAddr>,
    pub tailscale: Tailscale,
    /// The data directory was created by this run.
    pub created: bool,
    /// This computer was joined as admin by this run.
    pub joined: Option<ServerEntry>,
}

#[derive(Default)]
struct Current {
    /// None until the first check: the first check always sets what the server advertises.
    advertised: Option<Vec<String>>,
    listen: Vec<SocketAddr>,
    /// Goes up whenever `listen` changes. The serve loop compares it with the generation it is
    /// serving, so a change can never be missed, whatever the timing.
    generation: u64,
    tailscale: Tailscale,
    /// The state file is there only while this is true. Both change together, under the lock.
    listening: bool,
}

pub struct Host {
    pub server: Arc<Server>,
    pub data: PathBuf,
    pub created: bool,
    cfg: Mutex<HostConfig>,
    current: Mutex<Current>,
    /// One refresh at a time, so an older look at the network never overwrites a newer one.
    refreshing: Mutex<()>,
    wake: tokio::sync::Notify,
}

pub fn computer_name() -> String {
    let n = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_default();
    let n = if n.is_empty() {
        net::run_with_timeout(&mut std::process::Command::new(net::system_exe("hostname")), Duration::from_secs(2))
            .map(|o| String::from_utf8_lossy(&o).trim().to_string())
            .unwrap_or_default()
    } else {
        n
    };
    if n.is_empty() { "Ambar".into() } else { n }
}

pub fn user_name() -> String {
    let n = std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_default();
    let n: String = n.chars().filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.')).collect();
    if n.is_empty() { "admin".into() } else { n.to_lowercase() }
}

pub fn read_config(data: &Path) -> Option<HostConfig> {
    serde_json::from_slice(&std::fs::read(data.join(CONFIG)).ok()?).ok()
}

/// What to advertise, in invite order: Tailscale DNS name, Tailscale IPs, LAN, extras.
pub fn advertised(mode: Mode, ts: &Tailscale, lan: &[Ipv4Addr], extra: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if ts.running {
        out.extend(ts.dns_name.clone());
        out.extend(ts.ips.iter().map(|ip| ip.to_string()));
    }
    if mode != Mode::Default {
        out.extend(lan.iter().map(|ip| ip.to_string()));
    }
    for e in extra {
        if !out.contains(e) {
            out.push(e.clone());
        }
    }
    out
}

pub fn listen_set(mode: Mode, port: u16, ts: &Tailscale, lan: &[Ipv4Addr]) -> Vec<SocketAddr> {
    if mode == Mode::Public {
        return vec![SocketAddr::from(([0, 0, 0, 0], port))];
    }
    let mut out = vec![SocketAddr::from(([127, 0, 0, 1], port))];
    if ts.running {
        out.extend(ts.ips.iter().map(|ip| SocketAddr::new(*ip, port)));
    }
    if mode == Mode::Lan {
        out.extend(lan.iter().map(|ip| SocketAddr::new(IpAddr::V4(*ip), port)));
    }
    out
}

impl Host {
    /// Loads or creates the data directory and the host settings. Blocking.
    pub fn prepare(opts: HostOptions) -> Result<Arc<Host>> {
        Self::prepare_with(opts, None)
    }

    /// `gui`: Some(true) marks a host started from the app (resumed when the app opens).
    pub fn prepare_with(opts: HostOptions, gui: Option<bool>) -> Result<Arc<Host>> {
        let data = opts.data.clone().unwrap_or_else(hosted_data_dir);
        let created = !Server::is_initialised(&data);
        let old = read_config(&data);
        let cfg = HostConfig {
            name: opts.name.or(old.as_ref().map(|c| c.name.clone())).unwrap_or_else(computer_name),
            user: opts.user.or(old.as_ref().map(|c| c.user.clone())).unwrap_or_else(user_name),
            port: opts.port.or(old.as_ref().map(|c| c.port)).unwrap_or(ambar_core::model::DEFAULT_PORT),
            mode: opts.mode.or(old.as_ref().map(|c| c.mode)).unwrap_or_default(),
            extra: opts.extra.or(old.as_ref().map(|c| c.extra.clone())).unwrap_or_default(),
            gui: gui.or(old.as_ref().map(|c| c.gui)).unwrap_or(false),
            last_backup: old.as_ref().and_then(|c| c.last_backup),
        };
        let password = opts.password.filter(|p| !p.0.is_empty());
        let locked = || {
            ambar_server::DataLock::take(&data).map_err(|e| match e.code {
                Code::AlreadyExists => already_hosting(),
                _ => e,
            })
        };
        // Everything that can refuse comes before the first change: an older server that still runs from
        // this folder must find it as it was, and an upgrade of the database cannot be undone.
        let lock = if created {
            // Refused before anything exists: a server always has an admin who can sign in.
            let Some(p) = &password else {
                return Err(AmbarError::new(
                    Code::PasswordRequired,
                    format!("A new server needs a password for its admin account, {:?}.", cfg.user),
                )
                .hint("Run `ambar host` in a terminal, or pass the password with --password-stdin."));
            };
            ambar_server::check_server_name(&cfg.name)?;
            ambar_server::check_new_account(&cfg.user, p)?;
            port_is_free(&cfg)?;
            let lock = locked()?;
            lock.init_with_admin(&cfg.name, &cfg.user, p)?;
            lock
        } else {
            let lock = locked()?;
            port_is_free(&cfg)?;
            lock
        };
        let server = lock.open()?;
        // Under the lock, and on top of what is on disk now: a backup may have just recorded itself.
        let cfg = with_config_lock(&data, || {
            let mut cfg = cfg;
            if let Some(now) = read_config(&data) {
                cfg.last_backup = now.last_backup.or(cfg.last_backup);
            }
            write_json(&data.join(CONFIG), &cfg)?;
            Ok(cfg)
        })?;
        // A server from before accounts, whose admin chooses a password now.
        if let Some(p) = password.filter(|_| !created) {
            server.first_password(&cfg.user, &p)?;
        }
        remember_data_dir(&data);
        let host = Arc::new(Host {
            server,
            data,
            created,
            cfg: Mutex::new(cfg),
            current: Mutex::new(Current::default()),
            refreshing: Mutex::new(()),
            wake: tokio::sync::Notify::new(),
        });
        host.refresh();
        Ok(host)
    }

    pub fn cfg(&self) -> HostConfig {
        self.cfg.lock().unwrap().clone()
    }

    /// Re-reads host.json and looks at the network again. A changed listen set restarts the listeners.
    pub fn refresh(&self) {
        let _one = self.refreshing.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(disk) = read_config(&self.data) {
            *self.cfg.lock().unwrap() = disk;
        }
        let cfg = self.cfg();
        let ts = net::tailscale();
        let lan = if cfg.mode == Mode::Default { vec![] } else { net::lan_addresses() };
        let adv = advertised(cfg.mode, &ts, &lan, &cfg.extra);
        let listen = listen_set(cfg.mode, cfg.port, &ts, &lan);
        let mut cur = self.current.lock().unwrap();
        // Always set on the first check: the port must be right even when nothing is advertised.
        if cur.advertised.as_ref() != Some(&adv) || cur.listen.first().map(|a| a.port()) != Some(cfg.port) {
            self.server.set_advertised(adv.clone(), cfg.port);
        }
        let generation = if cur.listen == listen { cur.generation } else { cur.generation + 1 };
        *cur = Current { advertised: Some(adv), listen, generation, tailscale: ts, listening: cur.listening };
        self.write_state(&cur, &cfg);
    }

    /// Tells other processes about this host, once it listens.
    fn write_state(&self, cur: &Current, cfg: &HostConfig) {
        if !cur.listening {
            return;
        }
        let state = HostState {
            pid: std::process::id(),
            port: cfg.port,
            mode: cfg.mode,
            addresses: cur.advertised.clone().unwrap_or_default(),
            listen: cur.listen.clone(),
            updated: now(),
            version: env!("CARGO_PKG_VERSION").into(),
        };
        let _ = write_json(&self.data.join(STATE), &state);
    }

    /// Changes the network mode and/or extra addresses, persists them and applies them now. Blocking.
    pub fn reconfigure(&self, mode: Option<Mode>, extra: Option<Vec<String>>) -> Result<()> {
        update_config(&self.data, |c| {
            if let Some(m) = mode {
                c.mode = m;
            }
            if let Some(e) = extra {
                c.extra = e;
            }
        })?;
        self.recheck();
        Ok(())
    }

    /// Looks again right now (e.g. Tailscale just connected) instead of waiting for the next check. Blocking.
    pub fn recheck(&self) {
        self.refresh();
        self.wake.notify_one();
    }

    pub fn summary(&self, joined: Option<ServerEntry>) -> HostSummary {
        let cfg = self.cfg();
        let cur = self.current.lock().unwrap();
        HostSummary {
            data: self.data.clone(),
            name: cfg.name,
            user: cfg.user,
            port: cfg.port,
            mode: cfg.mode,
            addresses: cur.advertised.clone().unwrap_or_default(),
            listen: cur.listen.clone(),
            tailscale: cur.tailscale.clone(),
            created: self.created,
            joined,
        }
    }

    fn addresses(&self) -> Vec<String> {
        self.current.lock().unwrap().advertised.clone().unwrap_or_default()
    }

    /// Serves until `shutdown` completes. `on_change` hears about new addresses.
    pub async fn run(
        self: Arc<Self>,
        shutdown: impl Future<Output = ()> + Send + 'static,
        on_change: impl Fn(&[String]) + Send + 'static,
    ) -> Result<()> {
        self.run_ready(shutdown, on_change, None).await
    }

    /// Like [`Host::run`]; `ready` hears once the listeners are bound. If binding fails, `run_ready`
    /// returns the error and `ready` is dropped unsent.
    pub async fn run_ready(
        self: Arc<Self>,
        shutdown: impl Future<Output = ()> + Send + 'static,
        on_change: impl Fn(&[String]) + Send + 'static,
        mut ready: Option<tokio::sync::oneshot::Sender<()>>,
    ) -> Result<()> {
        tokio::pin!(shutdown);
        let mut seen = self.addresses();
        let result = loop {
            let (listen, serving_gen) = {
                let cur = self.current.lock().unwrap();
                (cur.listen.clone(), cur.generation)
            };
            let listeners = match bind_all(&listen) {
                Ok(l) => l,
                Err(e) => break Err(e),
            };
            {
                let cfg = self.cfg();
                let mut cur = self.current.lock().unwrap();
                cur.listening = true;
                self.write_state(&cur, &cfg);
            }
            if let Some(r) = ready.take() {
                let _ = r.send(());
            }
            let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
            let mut serving = tokio::spawn(self.server.clone().serve_listeners(listeners, async {
                let _ = stop_rx.await;
            }));
            let restart = loop {
                tokio::select! {
                    _ = &mut shutdown => break false,
                    r = &mut serving => {
                        self.remove_state();
                        return match r {
                            Ok(r) => r,
                            Err(e) => Err(AmbarError::internal(e)),
                        };
                    }
                    _ = tokio::time::sleep(RECHECK) => {
                        let me = self.clone();
                        let _ = tokio::task::spawn_blocking(move || me.refresh()).await;
                    }
                    _ = self.wake.notified() => {}
                }
                let now = self.addresses();
                if now != seen {
                    on_change(&now);
                    seen = now;
                }
                if self.current.lock().unwrap().generation != serving_gen {
                    break true;
                }
            };
            // The old listeners are closed before the new ones bind.
            let _ = stop_tx.send(());
            let _ = serving.await;
            if !restart {
                break Ok(());
            }
        };
        self.remove_state();
        result
    }

    /// A host that never got to listen has none to remove.
    fn remove_state(&self) {
        let mut cur = self.current.lock().unwrap();
        if std::mem::take(&mut cur.listening) {
            let _ = std::fs::remove_file(self.data.join(STATE));
        }
    }

    /// Signs this computer's client in as the host's own account if it does not know the server yet.
    /// Needs no password: this process has the data directory. Somebody who signed out here stays
    /// signed out. Blocking; the server must be serving.
    pub fn join_self(&self) -> Result<Option<ServerEntry>> {
        let id = self.server.info().server_id;
        if ambar_client::servers()?.iter().any(|s| s.server_id == id) {
            return Ok(None);
        }
        let cfg = self.cfg();
        wait_listening(cfg.port)?;
        let (token, user) = self.server.owner_session(&cfg.user, &computer_name())?;
        let entry = ServerEntry {
            server_id: id,
            name: self.server.info().name,
            user: user.name,
            role: user.role,
            addresses: vec!["127.0.0.1".into()],
            port: cfg.port,
        };
        ambar_client::Home::default().adopt(entry, self.server.fingerprint(), token).map(Some)
    }
}

fn already_hosting() -> AmbarError {
    AmbarError::new(Code::AlreadyHosting, "Another Ambar is still running this server, perhaps an earlier version. Nothing was changed.")
        .hint("Quit that Ambar, then start this one again.")
}

/// Whether the server will be able to listen on this computer.
fn port_is_free(cfg: &HostConfig) -> Result<()> {
    bind_all(&listen_set(cfg.mode, cfg.port, &Tailscale::default(), &[])).map(drop)
}

/// Where others reach the server `server_id`, if it is running on this computer.
pub fn hosted_here(server_id: &str) -> Option<(Vec<String>, u16)> {
    let data = hosted_data_dir();
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(data.join("server.json")).ok()?).ok()?;
    let state = read_state(&data).filter(|s| now() - s.updated <= STATE_FRESH_SECS)?;
    (json["id"] == server_id).then_some((state.addresses, state.port))
}

/// Binds every address; loopback must work, others (an interface going down) are skipped.
fn bind_all(listen: &[SocketAddr]) -> Result<Vec<std::net::TcpListener>> {
    let mut out = Vec::new();
    let mut first_error = None;
    for addr in listen {
        match std::net::TcpListener::bind(addr) {
            Ok(l) => out.push(l),
            Err(e) => {
                let err = bind_error(*addr, &e);
                if addr.ip().is_loopback() {
                    return Err(err);
                }
                tracing::warn!("{}", err.message);
                first_error.get_or_insert(err);
            }
        }
    }
    if out.is_empty() {
        return Err(first_error.unwrap_or_else(|| AmbarError::invalid("No address to listen on.")));
    }
    Ok(out)
}

fn bind_error(addr: SocketAddr, e: &std::io::Error) -> AmbarError {
    use std::io::ErrorKind;
    match e.kind() {
        ErrorKind::AddrInUse => AmbarError::new(Code::AlreadyExists, format!("Port {} is already in use on {}.", addr.port(), addr.ip()))
            .hint("Another Ambar server (or another program) is using it. Stop it, or choose another port."),
        ErrorKind::AddrNotAvailable => AmbarError::invalid(format!("{} is not an address of this computer.", addr.ip())),
        ErrorKind::PermissionDenied => {
            AmbarError::new(Code::Forbidden, format!("Not allowed to listen on {addr}.")).hint("Choose a port above 1024.")
        }
        _ => AmbarError::internal(format!("cannot listen on {addr}: {e}")),
    }
}

pub fn wait_listening(port: u16) -> Result<()> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    for _ in 0..200 {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(AmbarError::new(Code::Offline, format!("The server did not start listening on {addr}.")))
}

/// Is a server answering on this port on loopback (e.g. a separate `ambar host`)?
pub fn is_listening(port: u16) -> bool {
    TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_millis(300)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts_up() -> Tailscale {
        Tailscale {
            installed: true,
            running: true,
            state: "Running".into(),
            dns_name: Some("pc.tail1.ts.net".into()),
            ips: vec!["100.70.1.2".parse().unwrap()],
        }
    }

    #[test]
    fn addresses_in_order() {
        let lan = [Ipv4Addr::new(192, 168, 1, 5)];
        let extra = vec!["game.example.com".to_string()];
        assert_eq!(advertised(Mode::Lan, &ts_up(), &lan, &extra), ["pc.tail1.ts.net", "100.70.1.2", "192.168.1.5", "game.example.com"]);
        assert_eq!(advertised(Mode::Default, &ts_up(), &lan, &[]), ["pc.tail1.ts.net", "100.70.1.2"]);
        assert!(advertised(Mode::Default, &Tailscale::default(), &lan, &[]).is_empty());
    }

    #[test]
    fn config_updates_keep_other_fields() {
        let dir = std::env::temp_dir().join(format!("ambar-hostcfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Older files without the newer fields, and the old name of the default mode, still load.
        std::fs::write(dir.join(CONFIG), r#"{"name":"S","user":"u","port":7421,"mode":"default"}"#).unwrap();
        assert_eq!(read_config(&dir).unwrap().mode, Mode::Default);
        update_config(&dir, |c| c.mode = Mode::Lan).unwrap();
        update_config(&dir, |c| c.last_backup = Some(5)).unwrap();
        let c = read_config(&dir).unwrap();
        assert_eq!((c.mode, c.last_backup, c.port, c.gui), (Mode::Lan, Some(5), 7421, false));
        let raw = std::fs::read_to_string(dir.join(CONFIG)).unwrap();
        assert!(raw.contains("\"lan\""));
        update_config(&dir, |c| c.mode = Mode::Default).unwrap();
        assert!(std::fs::read_to_string(dir.join(CONFIG)).unwrap().contains("\"tailscale\""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_config_updates_lose_nothing() {
        let dir = std::env::temp_dir().join(format!("ambar-hostlock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(CONFIG), r#"{"name":"S","user":"u","port":7421}"#).unwrap();
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    for j in 0..10 {
                        update_config(&dir, |c| c.extra.push(format!("{i}-{j}"))).unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(read_config(&dir).unwrap().extra.len(), 80);
        // No temporary files are left behind.
        let names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        assert!(names.iter().all(|n| !n.ends_with(".tmp")), "{names:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn listening_rules() {
        let lan = [Ipv4Addr::new(10, 0, 0, 7)];
        let d = listen_set(Mode::Default, 7420, &Tailscale::default(), &lan);
        assert_eq!(d, vec!["127.0.0.1:7420".parse().unwrap()]);
        let d = listen_set(Mode::Default, 7420, &ts_up(), &lan);
        assert_eq!(d.len(), 2);
        assert_eq!(listen_set(Mode::Lan, 1, &ts_up(), &lan).len(), 3);
        assert_eq!(listen_set(Mode::Public, 1, &ts_up(), &lan), vec!["0.0.0.0:1".parse().unwrap()]);
    }
}
