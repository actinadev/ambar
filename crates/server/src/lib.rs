//! The Ambar server: one data directory served over HTTPS. See `docs/DESIGN.md` §6 and §11.

mod api;
mod db;
pub mod maintenance;
mod password;
mod store;
mod throttle;
mod tls;

use ambar_core::model::{
    ChangeInfo, DEFAULT_PORT, InviteLink, InviteReply, InviteRequest, PROTOCOL_VERSION, ProjectInfo, Secret, ServerInfo, UserInfo,
};
use ambar_core::{AmbarError, Code, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::File;
use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, RwLock};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

const DB_FILE: &str = "ambar.db";
const SMALL_FILE: &str = "small.db";
const SERVER_JSON: &str = "server.json";
const LOCK_FILE: &str = "lock";
const TLS_DIR: &str = "tls";

/// Time in-flight requests get to finish after the shutdown signal.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(20);
/// A client that sends no request head for this long is disconnected (also ends idle keep-alive).
const HEADER_TIMEOUT: Duration = Duration::from_secs(120);
/// A client that accepts no reply bytes for this long is disconnected.
const WRITE_STALL: Duration = Duration::from_secs(120);
/// Open connections at once. Per address (an IPv6 /64 counts as one): generous, since a team behind
/// one NAT shares an address and each client keeps a few connections.
const MAX_CONNECTIONS: usize = 1024;
const MAX_CONNECTIONS_PER_ADDRESS: usize = 256;

pub(crate) fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ServerJson {
    id: String,
    name: String,
    #[serde(default = "default_port")]
    port: u16,
}
fn default_port() -> u16 {
    DEFAULT_PORT
}

fn read_server_json(data: &Path) -> Result<ServerJson> {
    let raw = std::fs::read(data.join(SERVER_JSON)).map_err(store::io_err)?;
    serde_json::from_slice(&raw).map_err(|_| AmbarError::new(Code::Corrupt, "server.json is damaged."))
}

/// Exclusive lock on `data/lock`, held for as long as the value lives.
pub(crate) fn lock_data_dir(data: &Path) -> Result<File> {
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(data.join(LOCK_FILE)).map_err(store::io_err)?;
    match f.try_lock() {
        Ok(()) => Ok(f),
        Err(std::fs::TryLockError::WouldBlock) => {
            Err(AmbarError::new(Code::AlreadyExists, "Another Ambar process is using this data directory.")
                .hint("Stop the running server first."))
        }
        Err(std::fs::TryLockError::Error(e)) => Err(store::io_err(e)),
    }
}

/// The exclusive use of a data directory. Whoever holds it is the only server, or the only one to
/// create one or to clean up; every version of Ambar takes the same lock. The system releases it
/// when the process ends in whatever way.
pub struct DataLock {
    data: PathBuf,
    file: File,
}

impl DataLock {
    /// Creates the directory if needed. `already_exists` if somebody else holds it.
    pub fn take(data: &Path) -> Result<DataLock> {
        std::fs::create_dir_all(data).map_err(store::io_err)?;
        Ok(DataLock { data: data.to_path_buf(), file: lock_data_dir(data)? })
    }

    /// [`Server::init_with_admin`]
    pub fn init_with_admin(&self, name: &str, admin: &str, password: &Secret) -> Result<()> {
        check_new_account(admin, password)?;
        Server::create(self, name, Some((admin, password)))
    }

    /// [`Server::open`]
    pub fn open(self) -> Result<Arc<Server>> {
        Server::open_locked(self)
    }
}

/// Owns the data directory while it lives.
pub struct Server {
    data: PathBuf,
    id: String,
    name: String,
    db: db::Db,
    small: db::Db,
    tls: Arc<rustls::ServerConfig>,
    fingerprint: String,
    advertised: RwLock<(Vec<String>, u16)>,
    limits: api::Limits,
    inflight: store::InFlight,
    throttle: throttle::Throttle,
    /// Argon2 takes 64 MiB each time.
    hashing: Arc<tokio::sync::Semaphore>,
    seen: Seen<i64>,
    seen_sessions: Seen<[u8; 32]>,
    submitted: tokio::sync::Notify,
    _lock: File,
}

/// Passwords hashed or checked at once.
const HASHING: usize = 4;

/// Remembers recent writes, so that a burst of requests causes one.
struct Seen<K>(Mutex<HashMap<K, i64>>);

impl<K: std::hash::Hash + Eq> Seen<K> {
    fn new() -> Self {
        Self(Mutex::new(HashMap::new()))
    }

    /// True at most once per `every` seconds and key.
    fn due(&self, key: K, now: i64, every: i64) -> bool {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if m.len() >= 10_000 {
            m.retain(|_, last| now - *last < every);
        }
        let last = m.entry(key).or_insert(i64::MIN / 2);
        let due = now - *last >= every;
        if due {
            *last = now;
        }
        due
    }
}

/// Whether `password` may be chosen by `user`, and `user` is a possible name. For asking again before
/// anything is created.
pub fn check_new_account(user: &str, password: &Secret) -> Result<()> {
    let user = db::check_name("user", user, 32)?;
    password::check(&user, password)
}

/// The name of a server, trimmed, if it may have that name.
pub fn check_server_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
        return Err(AmbarError::invalid("A server name must be 1 to 64 characters long."));
    }
    Ok(name)
}

/// Whether `password` may be chosen by `user`.
pub fn check_password(user: &str, password: &Secret) -> Result<()> {
    password::check(user, password)
}

/// Replaces the password of an account and ends its sessions, without knowing the old one: for the
/// owner of the data directory. The server may be running.
pub fn reset_password(data: &Path, name: &str, password: &Secret) -> Result<()> {
    if !Server::is_initialised(data) {
        return Err(AmbarError::new(Code::NotFound, format!("{} does not hold an Ambar server.", data.display()))
            .hint("Give the server's data folder with --data DIR."));
    }
    password::check(name, password)?;
    let mut c = db::connect_current(&data.join(DB_FILE))?;
    let hash = password::hash(password)?;
    use db::SqlResult;
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).sql()?;
    db::reset_password(&tx, name, &hash)?;
    tx.commit().sql()
}

impl Server {
    pub fn is_initialised(data: &Path) -> bool {
        data.join(SERVER_JSON).is_file() && data.join(DB_FILE).is_file()
    }

    /// Creates the data directory, keys and database. Fails if already initialised.
    pub fn init(data: &Path, name: &str) -> Result<()> {
        check_server_name(name)?;
        Self::create(&DataLock::take(data)?, name, None)
    }

    /// [`Server::init`] with its first account. An initialised directory has both or neither.
    pub fn init_with_admin(data: &Path, name: &str, admin: &str, password: &Secret) -> Result<()> {
        check_server_name(name)?;
        check_new_account(admin, password)?;
        DataLock::take(data)?.init_with_admin(name, admin, password)
    }

    fn create(lock: &DataLock, name: &str, admin: Option<(&str, &Secret)>) -> Result<()> {
        let data = &lock.data;
        let name = check_server_name(name)?;
        if Self::is_initialised(data) {
            return Err(AmbarError::new(Code::AlreadyExists, "This folder already holds an Ambar server."));
        }
        store::ensure_dirs(data)?;
        let tls_dir = data.join(TLS_DIR);
        if !tls::exists(&tls_dir) {
            tls::generate(&tls_dir)?;
        }
        let db = db::Db::open(&data.join(DB_FILE))?;
        if let Some((admin, password)) = admin {
            let hash = password::hash(password)?;
            db.write(|tx| db::owner_account(tx, admin, Some(&hash), now()))?;
        }
        drop(db);
        drop(db::Db::open_small(&data.join(SMALL_FILE))?);
        // Written last: its presence is what makes the directory initialised.
        let json = ServerJson { id: db::random_hex(16), name: name.to_string(), port: DEFAULT_PORT };
        store::atomic_write(&data.join(SERVER_JSON), &serde_json::to_vec_pretty(&json)?, false)
    }

    /// Opens an initialised data directory and takes its process lock.
    pub fn open(data: &Path) -> Result<Arc<Server>> {
        if !Self::is_initialised(data) {
            return Err(AmbarError::new(Code::NotFound, "This folder does not hold an Ambar server.").hint("Create one with `ambar host`."));
        }
        Self::open_locked(DataLock::take(data)?)
    }

    fn open_locked(DataLock { data, file: lock }: DataLock) -> Result<Arc<Server>> {
        let data = data.as_path();
        store::ensure_dirs(data)?;
        // Leftovers of interrupted uploads; nothing refers to them.
        if let Ok(entries) = std::fs::read_dir(data.join("tmp")) {
            for e in entries.flatten() {
                let _ = std::fs::remove_file(e.path());
            }
        }
        let json = read_server_json(data)?;
        let (tls, fingerprint) = tls::load(&data.join(TLS_DIR))?;
        let db = db::Db::open(&data.join(DB_FILE))?;
        let small = db::Db::open_small(&data.join(SMALL_FILE))?;
        Ok(Arc::new(Server {
            data: data.to_path_buf(),
            id: json.id,
            name: json.name,
            db,
            small,
            tls,
            fingerprint,
            advertised: RwLock::new((Vec::new(), json.port)),
            limits: api::Limits::default(),
            inflight: store::InFlight::default(),
            throttle: throttle::Throttle::default(),
            hashing: Arc::new(tokio::sync::Semaphore::new(HASHING)),
            seen: Seen::new(),
            seen_sessions: Seen::new(),
            submitted: tokio::sync::Notify::new(),
            _lock: lock,
        }))
    }

    pub fn info(&self) -> ServerInfo {
        ServerInfo {
            server_id: self.id.clone(),
            name: self.name.clone(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            protocol: PROTOCOL_VERSION,
        }
    }

    /// SHA-256 of the certificate, base64url without padding, as in `InviteLink`.
    pub fn fingerprint(&self) -> String {
        self.fingerprint.clone()
    }

    /// What invites advertise. Set before serving; may be updated while running.
    pub fn set_advertised(&self, addresses: Vec<String>, port: u16) {
        *self.advertised.write().unwrap_or_else(|e| e.into_inner()) = (addresses, port);
    }

    pub fn create_invite(&self, req: InviteRequest) -> Result<InviteReply> {
        self.create_invite_checked(req, |_| Ok(()))
    }

    /// `create_invite`, with `check` run first in the same transaction.
    fn create_invite_checked(&self, req: InviteRequest, check: impl FnOnce(&rusqlite::Connection) -> Result<()>) -> Result<InviteReply> {
        let (code, name, expires) = self.db.write(|tx| {
            check(tx)?;
            db::create_invite(tx, &req, now())
        })?;
        let (addresses, port) = self.advertised.read().unwrap_or_else(|e| e.into_inner()).clone();
        let link = InviteLink { addresses: addresses.clone(), port, fingerprint: self.fingerprint.clone(), code: code.clone(), name };
        Ok(InviteReply { code, link: link.encode(), addresses, expires })
    }

    fn stores(&self) -> store::Stores<'_> {
        store::Stores { db: &self.db, small: &self.small, data: &self.data }
    }

    pub fn users(&self) -> Result<Vec<UserInfo>> {
        self.db.read(db::users)
    }

    /// Resolves once something may have been submitted since the last time. For one listener, which
    /// then reads what is new: a repeated submit wakes it too.
    pub async fn submitted(&self) {
        self.submitted.notified().await
    }

    pub fn projects(&self) -> Result<Vec<ProjectInfo>> {
        self.db.read(db::projects)
    }

    /// The changes of a project after change `after`, oldest first; of more than `most`, the newest.
    pub fn changes_after(&self, project: i64, after: u64, most: u64) -> Result<Vec<ChangeInfo>> {
        let mut new = self.db.read(|c| db::history(c, project, None, None, Some(most)))?;
        new.retain(|c| c.change > after);
        new.reverse();
        Ok(new)
    }

    /// The first `most` paths of a change, in order.
    pub fn change_paths(&self, project: i64, change: u64, most: u64) -> Result<Vec<String>> {
        self.db.read(|c| db::change_paths(c, project, change, most))
    }

    /// Signs the computer that runs the server in to the owner's account, without a password: whoever
    /// can open the data directory can change every password anyway. Creates the account (admin) if
    /// there is none. Returns the token.
    pub fn owner_session(&self, user: &str, device: &str) -> Result<(String, UserInfo)> {
        self.db.write(|tx| {
            let id = db::owner_account(tx, user, None, now())?;
            Ok((db::create_session(tx, id, device, true, now())?, db::user_by_id(tx, id)?))
        })
    }

    /// Gives `user` a password if the account exists and has none yet.
    pub fn first_password(&self, user: &str, password: &Secret) -> Result<()> {
        if self.db.read(|c| db::account(c, user))?.is_none_or(|a| a.disabled || a.password.is_some()) {
            return Ok(());
        }
        password::check(user, password)?;
        let hash = password::hash(password)?;
        self.db.write(|tx| db::first_password(tx, user, &hash))
    }

    /// Listens on every address that can be bound. A loopback address that fails is fatal (another
    /// server probably runs); others only warn, as long as one address works.
    pub async fn serve(self: Arc<Self>, listen: Vec<SocketAddr>, shutdown: impl Future<Output = ()> + Send + 'static) -> Result<()> {
        if listen.is_empty() {
            return Err(AmbarError::invalid("No address to listen on."));
        }
        let mut listeners = Vec::new();
        let mut first_error = None;
        for addr in &listen {
            match std::net::TcpListener::bind(addr) {
                Ok(l) => listeners.push(l),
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
        if listeners.is_empty() {
            return Err(first_error.unwrap_or_else(|| AmbarError::invalid("No address to listen on.")));
        }
        self.serve_listeners(listeners, shutdown).await
    }

    /// Serves on sockets the caller has already bound (tests use port 0 this way).
    pub async fn serve_listeners(
        self: Arc<Self>,
        listeners: Vec<std::net::TcpListener>,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> Result<()> {
        let app = api::router(self.clone()).into_make_service_with_connect_info::<SocketAddr>();
        let control = axum_server::Control::new();
        let conns = Arc::new(Connections::default());
        let tls = axum_server::tls_rustls::RustlsConfig::from_config(self.tls.clone());
        let mut tasks = tokio::task::JoinSet::new();
        for l in listeners {
            l.set_nonblocking(true).map_err(store::io_err)?;
            let local = l.local_addr().map_err(store::io_err)?;
            let acceptor = axum_server::tls_rustls::RustlsAcceptor::new(tls.clone())
                .handshake_timeout(Duration::from_secs(20))
                .acceptor(StallAcceptor(conns.clone()));
            let mut server = axum_server::from_tcp(l)
                .map_err(store::io_err)?
                .acceptor(acceptor)
                .handle(axum_server::Handle::with_control(control.clone()))
                .http1_only();
            server.http_builder().http1().header_read_timeout(HEADER_TIMEOUT);
            tracing::info!("listening on https://{local}");
            let app = app.clone();
            tasks.spawn(async move { server.serve(app).await });
        }
        let failed = tokio::select! {
            _ = shutdown => None,
            Some(r) = tasks.join_next() => Some(r),
        };
        control.graceful_shutdown(Some(SHUTDOWN_GRACE));
        while tasks.join_next().await.is_some() {}
        match failed {
            Some(Ok(Err(e))) => Err(store::io_err(e)),
            Some(Err(e)) => Err(AmbarError::internal(format!("listener failed: {e}"))),
            _ => Ok(()),
        }
    }
}

fn bind_error(addr: SocketAddr, e: &io::Error) -> AmbarError {
    match e.kind() {
        io::ErrorKind::AddrInUse => {
            AmbarError::new(Code::AlreadyExists, format!("Port {} is already in use on {}.", addr.port(), addr.ip()))
                .hint("Another Ambar server (or another program) is using it. Stop it, or choose another port.")
        }
        io::ErrorKind::AddrNotAvailable => AmbarError::invalid(format!("{} is not an address of this computer.", addr.ip())),
        io::ErrorKind::PermissionDenied => {
            AmbarError::new(Code::Forbidden, format!("Not allowed to listen on {addr}.")).hint("Choose a port above 1024.")
        }
        _ => AmbarError::internal(format!("cannot listen on {addr}: {e}")),
    }
}

/// Open connections: (total, per address).
#[derive(Default)]
struct Connections(Mutex<(usize, HashMap<IpAddr, usize>)>);

/// One counted connection; uncounted on drop.
struct Counted {
    conns: Arc<Connections>,
    ip: IpAddr,
}

impl Connections {
    fn admit(self: &Arc<Self>, ip: IpAddr) -> Option<Counted> {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let (total, per) = &mut *g;
        let n = per.entry(ip).or_insert(0);
        if *total >= MAX_CONNECTIONS || *n >= MAX_CONNECTIONS_PER_ADDRESS {
            if *n == 0 {
                per.remove(&ip);
            }
            return None;
        }
        *n += 1;
        *total += 1;
        Some(Counted { conns: self.clone(), ip })
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        let mut g = self.conns.0.lock().unwrap_or_else(|e| e.into_inner());
        let (total, per) = &mut *g;
        *total -= 1;
        if let Some(n) = per.get_mut(&self.ip) {
            *n -= 1;
            if *n == 0 {
                per.remove(&self.ip);
            }
        }
    }
}

/// Counts accepted sockets (closing those over the limits) and wraps them in [`StallGuard`].
#[derive(Clone)]
struct StallAcceptor(Arc<Connections>);

impl<S> axum_server::accept::Accept<tokio::net::TcpStream, S> for StallAcceptor {
    type Stream = StallGuard<tokio::net::TcpStream>;
    type Service = S;
    type Future = std::future::Ready<io::Result<(Self::Stream, S)>>;

    fn accept(&self, stream: tokio::net::TcpStream, service: S) -> Self::Future {
        let counted = stream.peer_addr().ok().and_then(|a| self.0.admit(api::rate_key(a.ip())));
        let Some(counted) = counted else {
            tracing::debug!("connection refused: too many open connections");
            return std::future::ready(Err(io::Error::other("too many connections")));
        };
        let _ = stream.set_nodelay(true);
        std::future::ready(Ok((StallGuard { inner: stream, stalled: None, _counted: counted }, service)))
    }
}

/// Fails writes that make no progress for `WRITE_STALL`: a client that stops reading a reply would
/// otherwise hold its connection and the reply's memory forever. Reads need no guard here: hyper
/// times out request heads and `api::read_body` times out bodies.
struct StallGuard<T> {
    inner: T,
    stalled: Option<Pin<Box<tokio::time::Sleep>>>,
    _counted: Counted,
}

impl<T> StallGuard<T> {
    fn check<R>(&mut self, cx: &mut Context<'_>, r: Poll<io::Result<R>>) -> Poll<io::Result<R>> {
        if r.is_ready() {
            self.stalled = None;
            return r;
        }
        let timer = self.stalled.get_or_insert_with(|| Box::pin(tokio::time::sleep(WRITE_STALL)));
        if timer.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(io::Error::new(io::ErrorKind::TimedOut, "client stopped reading")));
        }
        Poll::Pending
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for StallGuard<T> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for StallGuard<T> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let r = Pin::new(&mut self.inner).poll_write(cx, buf);
        self.check(cx, r)
    }
    fn poll_write_vectored(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bufs: &[io::IoSlice<'_>]) -> Poll<io::Result<usize>> {
        let r = Pin::new(&mut self.inner).poll_write_vectored(cx, bufs);
        self.check(cx, r)
    }
    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let r = Pin::new(&mut self.inner).poll_flush(cx);
        self.check(cx, r)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let r = Pin::new(&mut self.inner).poll_shutdown(cx);
        self.check(cx, r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// One request without TLS; (status, body).
    fn http(addr: SocketAddr, method: &str, path: &str, token: &str, body: &str) -> (u16, serde_json::Value) {
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        write!(
            s,
            "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut reply = String::new();
        s.read_to_string(&mut reply).unwrap();
        let status = reply.split_whitespace().nth(1).unwrap().parse().unwrap();
        (status, serde_json::from_str(reply.split("\r\n\r\n").nth(1).unwrap()).unwrap_or_default())
    }

    /// A data directory whose database was written before there were passwords: everybody stays signed
    /// in, open invites work, and maintenance does not mind the copy beside it.
    #[test]
    fn a_server_from_before_accounts_is_upgraded_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        Server::init(&data, "Old").unwrap();
        let file = data.join(DB_FILE);
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(data.join(format!("{DB_FILE}{ext}")));
        }
        {
            let c = db::tests::v1(&file);
            let blob = |s: &str| db::secret_hash(s).to_vec();
            c.execute_batch(
                "INSERT INTO users (id, name, name_key, role, created, last_seen, disabled) VALUES
                   (1, 'Boss', 'boss', 'admin', 100, 200, 0), (2, 'Ali', 'ali', 'member', 100, NULL, 0), (3, 'Gone', 'gone', 'member', 100, 150, 1);
                 INSERT INTO projects (name, name_key, engine, lock_patterns, created) VALUES ('Game', 'game', 'unreal', '[]', 100);",
            )
            .unwrap();
            for (token, user, device) in [("boss-pc", 1, "PC"), ("boss-laptop", 1, "Laptop"), ("ali-pc", 2, "PC")] {
                c.execute("INSERT INTO tokens VALUES (?1, ?2, ?3, 120)", rusqlite::params![blob(token), user, device]).unwrap();
            }
            for (code, name, role) in [("for-ali", "Ali", "member"), ("for-veli", "Veli", "viewer")] {
                c.execute("INSERT INTO invites VALUES (?1, ?2, ?3, 120, ?4)", rusqlite::params![blob(code), name, role, now() + 1000])
                    .unwrap();
            }
        }
        // Older data under a newer program, without a server start in between.
        assert_eq!(maintenance::verify(&data).unwrap().problems.len(), 0);
        let e = reset_password(&data, "Boss", &Secret("a new password".into())).unwrap_err();
        assert_eq!(e.code, Code::IncompatibleVersion, "only a server start upgrades: {}", e.message);

        let server = Server::open(&data).unwrap();
        assert!(data.join("ambar.db.before-v2").is_file());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let addr = listener.local_addr().unwrap();
        let app = api::router(server.clone()).into_make_service_with_connect_info::<SocketAddr>();
        let serving = rt.spawn(async move { axum::serve(listener, app).await });

        for (token, name) in [("boss-pc", "Boss"), ("boss-laptop", "Boss"), ("ali-pc", "Ali")] {
            let (status, me) = http(addr, "GET", "/v1/me", token, "");
            assert_eq!((status, me["name"].as_str()), (200, Some(name)), "{me}");
            assert_eq!(me["password_set"], false);
        }
        let (_, list) = http(addr, "GET", "/v1/sessions", "boss-pc", "");
        let list: Vec<ambar_core::model::SessionInfo> = serde_json::from_value(list).unwrap();
        assert_eq!(list.len(), 2);
        assert!(list[0].id.len() == 16 && list[0].id != list[1].id);
        assert!(list.iter().all(|s| (s.expires - now() - 30 * 86_400).abs() < 60), "{list:?}");

        // Without a password there is no signing in; setting the first one needs no old one, and the
        // session that set it stays.
        let login = r#"{"user":"Boss","password":"nobody knows it","device":"d","protocol":1}"#;
        assert_eq!(http(addr, "POST", "/v1/login", "", login).1["error"]["code"], "bad_login");
        let (status, r) = http(addr, "POST", "/v1/password", "boss-pc", r#"{"new":"nobody knows it"}"#);
        assert_eq!(status, 200, "{r}");
        assert_eq!(http(addr, "POST", "/v1/login", "", login).0, 200);
        assert_eq!(http(addr, "GET", "/v1/me", "boss-pc", "").1["password_set"], true);
        assert_eq!(http(addr, "GET", "/v1/me", "boss-laptop", "").0, 401);

        // Invites from before: Ali has no password yet and chooses one; Veli's account is new.
        for (code, name) in [("for-ali", "Ali"), ("for-veli", "Veli")] {
            let body = |p: &str| format!(r#"{{"code":"{code}","device":"d","protocol":1{p}}}"#);
            assert_eq!(http(addr, "POST", "/v1/join", "", &body("")).1["error"]["code"], "password_required");
            let (status, r) = http(addr, "POST", "/v1/join", "", &body(r#","password":"correct horse"}"#.trim_end_matches('}')));
            assert_eq!((status, r["user"]["name"].as_str()), (200, Some(name)), "{r}");
        }
        assert_eq!(http(addr, "GET", "/v1/me", "ali-pc", "").0, 200, "an ordinary invite ends no session");

        let to = dir.path().join("backup");
        assert!(maintenance::backup(&data, &to).unwrap().problems.is_empty());
        assert!(!to.join("ambar.db.before-v2").exists());
        serving.abort();
        drop(rt);
        drop(server);
        assert!(maintenance::gc(&data).unwrap().problems.is_empty());
        assert!(maintenance::verify(&data).unwrap().problems.is_empty());
        // The copy is the old database, complete.
        let old = rusqlite::Connection::open(data.join("ambar.db.before-v2")).unwrap();
        let n: i64 = old.query_row("SELECT count(*) FROM tokens", [], |r| r.get(0)).unwrap();
        let v: i64 = old.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!((n, v), (3, 1));
        // The backup is a server of the new version.
        assert_eq!(Server::open(&to).unwrap().users().unwrap().len(), 4);
    }

    #[test]
    fn recent_writes_are_remembered() {
        let s = Seen::new();
        assert!(s.due(1, 1000, 300) && !s.due(1, 1299, 300) && s.due(1, 1300, 300) && s.due(2, 1300, 300));
        for k in 0..30_000 {
            s.due(k, 5000 + k, 300);
        }
        assert!(s.0.lock().unwrap().len() <= 10_001);
    }
}
