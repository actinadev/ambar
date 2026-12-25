//! `ambar ui`: the local web app's backend (DESIGN §11 and §13). `window.rs` shows it in a window of
//! its own; without a web view the browser does.
//!
//! Binds 127.0.0.1 only. Every `/api` request must carry the per-run token, a `Host` of exactly
//! `127.0.0.1:PORT` (DNS rebinding) and, if present, a matching `Origin`.
//!
//! The window and the browser are started with a one-time code instead of the token (a command line can be read by
//! other programs of the same user): the page trades it for the token once, within two minutes.

use crate::host::{Host, HostConfig, HostOptions, Mode};
use crate::instance::{self, Prefs};
use crate::ops::{self, OpCtx};
use ambar_client::Progress;
use ambar_core::{AmbarError, Code, Result};
use axum::body::Body;
use axum::extract::{Query, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use include_dir::{Dir, include_dir};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::watch;

static ASSETS: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/gui");

const CSP: &str =
    "default-src 'self'; img-src 'self' blob: data:; object-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";
const MAX_PREVIEW: u64 = 64 << 20;
/// How long the code on the browser's command line can be traded for the token.
const BOOT_CODE_LIFE: std::time::Duration = std::time::Duration::from_secs(120);

#[derive(Default)]
pub struct SharedProgress(Mutex<Option<(String, u64, u64)>>);

impl Progress for SharedProgress {
    fn update(&self, stage: &str, done: u64, total: u64) {
        *self.0.lock().unwrap() = Some((stage.to_string(), done, total));
    }
}

struct Hosting {
    host: Arc<Host>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<Result<()>>>,
}

/// What the page, or a second start of the app, wants from the window.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub enum Ask {
    /// To the front, perhaps with a new link in [`App::has_link`].
    Focus,
    Notify {
        title: String,
        body: String,
    },
    Quit,
    PickFolder(tokio::sync::oneshot::Sender<Option<String>>),
}

/// Returns whether it was delivered: false when the window is gone.
type Shell = Box<dyn Fn(Ask) -> bool + Send + Sync>;

/// How the app ends. *Quit* only asks for it (`App::closing`): operations finish first, and opening
/// Ambar again takes it back. Once `ended` is set nothing does.
#[derive(Default)]
struct Gate {
    ended: bool,
    /// The person will not wait for operations.
    forced: bool,
    /// Second starts that were told the app is open, and that the window has not dealt with yet.
    focusing: u32,
    /// The last wish (focus or quit) from before there was a shell.
    waiting: Option<Ask>,
}

/// Operations that only look; any other one is finished before the app ends.
const LOOKING: &[&str] = &[
    "status",
    "file_info",
    "files",
    "browse",
    "diff",
    "history",
    "show",
    "locks",
    "shelves",
    "trash",
    "projects",
    "users",
    "doctor",
    "account",
    "sessions",
    "server_link",
];

pub struct App {
    token: String,
    port: u16,
    agent: Option<String>,
    progress: Arc<SharedProgress>,
    hosting: Mutex<Option<Hosting>>,
    /// Why the server this app hosts is not running (it failed to resume, or stopped); shown in the UI.
    host_error: Mutex<Option<AmbarError>>,
    /// Held while starting or changing the hosted server: two clicks never start two servers.
    host_lock: tokio::sync::Mutex<()>,
    /// The one-time code the browser was opened with, and when it was made.
    boot_code: Mutex<Option<(String, std::time::Instant)>>,
    /// Whoever shows the app: the window, or the code that opens the browser.
    shell: OnceLock<Shell>,
    window: AtomicBool,
    focused: AtomicBool,
    /// An `ambar://` link nobody has looked at yet.
    link: Mutex<Option<String>>,
    /// What a second start proves itself with; empty: this app takes no second starts.
    secret: String,
    /// Operations that change something, by number.
    running: Mutex<Vec<(u64, String)>>,
    next_op: AtomicU64,
    /// Waiting for them to finish, to end then: no new ones.
    closing: AtomicBool,
    gate: Mutex<Gate>,
    /// Wakes whoever waits for the app to be ready to end.
    changed: tokio::sync::Notify,
    /// Open the app again once it has ended: a new version is waiting.
    relaunch: AtomicBool,
    /// A server is being started.
    starting: AtomicBool,
    /// True once the app is to end.
    stop: watch::Sender<bool>,
    /// True once it is known whether this app hosts a server again.
    resumed: watch::Sender<bool>,
}

/// Takes the operation off the list when it ends, whichever way.
struct Running(Arc<App>, u64);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.running.lock().unwrap().retain(|(n, _)| *n != self.1);
        self.0.changed.notify_one();
    }
}

impl App {
    fn new(port: u16, agent: Option<String>, secret: String, link: Option<String>) -> Self {
        App {
            token: rand_hex(32),
            port,
            agent,
            progress: Arc::new(SharedProgress::default()),
            hosting: Mutex::new(None),
            host_error: Mutex::new(None),
            host_lock: tokio::sync::Mutex::new(()),
            boot_code: Mutex::new(None),
            shell: OnceLock::new(),
            window: AtomicBool::new(false),
            focused: AtomicBool::new(false),
            link: Mutex::new(link),
            secret,
            running: Mutex::new(Vec::new()),
            next_op: AtomicU64::new(0),
            closing: AtomicBool::new(false),
            gate: Mutex::new(Gate::default()),
            changed: tokio::sync::Notify::new(),
            relaunch: AtomicBool::new(false),
            starting: AtomicBool::new(false),
            stop: watch::Sender::new(false),
            resumed: watch::Sender::new(false),
        }
    }

    pub fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// The address to open once, within two minutes.
    pub fn boot_url(&self) -> String {
        format!("{}/#code={}", self.origin(), self.new_boot_code())
    }

    /// Returns whether it reaches the window (perhaps once that is there).
    fn ask(&self, a: Ask) -> bool {
        let focus = matches!(a, Ask::Focus);
        {
            let mut g = self.gate.lock().unwrap();
            if g.ended {
                return false;
            }
            if self.shell.get().is_none() {
                if !matches!(a, Ask::Focus | Ask::Quit) {
                    return false;
                }
                g.focusing = u32::from(focus);
                g.waiting = Some(a);
                return true;
            }
            g.focusing += u32::from(focus);
        }
        let delivered = self.shell.get().is_some_and(|s| s(a));
        if focus && !delivered {
            self.focus_seen();
        }
        delivered
    }

    pub fn set_shell(&self, window: bool, f: impl Fn(Ask) -> bool + Send + Sync + 'static) {
        let waiting = {
            let mut g = self.gate.lock().unwrap();
            self.window.store(window, Ordering::SeqCst);
            let _ = self.shell.set(Box::new(f));
            g.waiting.take()
        };
        if let (Some(a), Some(shell)) = (waiting, self.shell.get()) {
            shell(a);
        }
    }

    /// The shell has brought the app up again, as `Ask::Focus` wanted.
    pub fn focus_seen(&self) {
        let mut g = self.gate.lock().unwrap();
        g.focusing = g.focusing.saturating_sub(1);
    }

    pub fn set_closing(&self, closing: bool) {
        {
            // Under the list's lock: an operation is either on it, or refused.
            let _running = self.running.lock().unwrap();
            let mut g = self.gate.lock().unwrap();
            self.closing.store(closing || g.ended, Ordering::SeqCst);
            if !closing && !g.ended {
                self.relaunch.store(false, Ordering::SeqCst);
            }
            g.forced &= closing || g.ended;
        }
        self.changed.notify_one();
    }

    /// Ends the app, unless the person opened it again in the meantime. From here on a second start
    /// is refused, and becomes the app itself.
    pub fn try_end(&self) -> bool {
        {
            let mut g = self.gate.lock().unwrap();
            if !g.ended && !g.forced && (g.focusing > 0 || !self.closing.load(Ordering::SeqCst)) {
                return false;
            }
            g.ended = true;
        }
        self.stop.send_replace(true);
        true
    }

    /// Ends the app whatever happens, e.g. because Windows shuts down.
    fn end(&self) {
        self.gate.lock().unwrap().ended = true;
        self.set_closing(true);
        self.stop.send_replace(true);
    }

    pub fn ended(&self) -> bool {
        self.gate.lock().unwrap().ended
    }

    /// The terminal wants the program to end. The first Ctrl-C asks like *Quit* does; the next one
    /// does not wait for operations (the window asks first); returns true if there is nothing left to
    /// ask, and the program should end on the spot.
    fn signal(&self, ctrl_c: bool) -> bool {
        if ctrl_c {
            let mut g = self.gate.lock().unwrap();
            if g.ended || g.forced {
                return true;
            }
            let again = self.closing.load(Ordering::SeqCst) || matches!(g.waiting, Some(Ask::Quit));
            if again && !self.window.load(Ordering::SeqCst) {
                g.forced = true;
                drop(g);
                self.changed.notify_one();
                return false;
            }
        }
        self.ask(Ask::Quit);
        false
    }

    /// An error if the app is ending: no server is started any more.
    fn not_ending(&self) -> Result<()> {
        if self.ended() { Err(closing_error()) } else { Ok(()) }
    }

    fn start_op(self: &Arc<Self>, op: &str) -> Result<Option<Running>> {
        if LOOKING.contains(&op) {
            return Ok(None);
        }
        let mut running = self.running.lock().unwrap();
        if self.closing.load(Ordering::SeqCst) {
            return Err(closing_error());
        }
        let n = self.next_op.fetch_add(1, Ordering::Relaxed);
        running.push((n, op.to_string()));
        Ok(Some(Running(self.clone(), n)))
    }

    /// The server this app hosts, while it is running.
    fn in_app_host(&self) -> Option<Arc<Host>> {
        let g = self.hosting.lock().unwrap();
        let h = g.as_ref()?;
        h.task.as_ref().is_some_and(|t| !t.is_finished()).then(|| h.host.clone())
    }

    /// A fresh one-time code for the browser's address; replaces any earlier one.
    fn new_boot_code(&self) -> String {
        let code = rand_hex(16);
        *self.boot_code.lock().unwrap() = Some((code.clone(), std::time::Instant::now()));
        code
    }

    /// The token, once, for the right code within its lifetime.
    fn trade_boot_code(&self, code: &str) -> Option<String> {
        let mut g = self.boot_code.lock().unwrap();
        let (want, made) = g.as_ref()?;
        if made.elapsed() > BOOT_CODE_LIFE {
            *g = None;
            return None;
        }
        if !eq_ct(code.as_bytes(), want.as_bytes()) {
            return None;
        }
        *g = None;
        Some(self.token.clone())
    }
}

fn closing_error() -> AmbarError {
    AmbarError::invalid("Ambar is closing.").hint("Open Ambar again, then repeat this.")
}

/// For the window.
#[cfg(any(windows, target_os = "macos"))]
impl App {
    pub fn port(&self) -> u16 {
        self.port
    }
    pub fn set_focused(&self, focused: bool) {
        self.focused.store(focused, Ordering::SeqCst);
    }
    pub fn closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
    }
    /// Resolves when an operation has ended or the app is to close. For one waiter.
    pub async fn changed(&self) {
        self.changed.notified().await;
    }
    /// A server is being started: closing the window keeps the app, as with a running one.
    pub fn starting(&self) -> bool {
        self.starting.load(Ordering::SeqCst)
    }
    pub fn has_link(&self) -> bool {
        self.link.lock().unwrap().is_some()
    }
    pub fn hosting_name(&self) -> Option<String> {
        self.in_app_host().map(|h| h.summary(None).name)
    }
    /// The operation that has to finish before the app may end, if any.
    pub fn running(&self) -> Option<String> {
        self.running.lock().unwrap().first().map(|(_, op)| ops::cli_name(op))
    }
}

type S = State<Arc<App>>;

fn reply(r: Result<Value>) -> Response {
    Json(ops::envelope(&r)).into_response()
}

fn refuse(status: StatusCode, msg: &str) -> Response {
    let e = AmbarError::new(if status == StatusCode::UNAUTHORIZED { Code::Unauthorized } else { Code::Forbidden }, msg);
    (status, Json(ops::envelope(&Err(e)))).into_response()
}

fn eq_ct(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn guard(State(app): S, req: Request, next: Next) -> Response {
    let h = req.headers();
    let want_host = format!("127.0.0.1:{}", app.port);
    if h.get(header::HOST).and_then(|v| v.to_str().ok()) != Some(want_host.as_str()) {
        return refuse(StatusCode::FORBIDDEN, "Wrong Host header.");
    }
    if let Some(origin) = h.get(header::ORIGIN)
        && origin.as_bytes() != format!("http://{want_host}").as_bytes()
    {
        return refuse(StatusCode::FORBIDDEN, "Cross-origin requests are not allowed.");
    }
    if req.uri().path() == "/api/app/focus" {
        let secret = h.get(instance::SECRET_HEADER).map(|v| v.as_bytes()).unwrap_or_default();
        if app.secret.is_empty() || !eq_ct(secret, app.secret.as_bytes()) {
            return refuse(StatusCode::UNAUTHORIZED, "Only Ambar itself may ask for this.");
        }
    } else if req.uri().path().starts_with("/api/") && req.uri().path() != "/api/session" {
        let token = h.get("x-ambar-token").map(|v| v.as_bytes()).unwrap_or_default();
        if !eq_ct(token, app.token.as_bytes()) {
            return refuse(StatusCode::UNAUTHORIZED, "Missing or wrong token. Reopen Ambar from its window.");
        }
    }
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert("cross-origin-resource-policy", HeaderValue::from_static("same-origin"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

fn content_type(path: &str) -> Option<&'static str> {
    let ext = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "json" => "application/json",
        "webmanifest" => "application/manifest+json",
        _ => return None,
    })
}

fn image_type(path: &str) -> Option<&'static str> {
    // No SVG: it can carry script.
    let ext = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        _ => return None,
    })
}

async fn asset(req: Request) -> Response {
    let path = req.uri().path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    match (ASSETS.get_file(path), content_type(path)) {
        (Some(f), Some(ct)) if !path.contains("..") => ([(header::CONTENT_TYPE, ct)], f.contents()).into_response(),
        _ => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

#[derive(Deserialize)]
struct OpReq {
    op: String,
    #[serde(default)]
    dir: Option<String>,
    #[serde(default)]
    args: Value,
}

fn base_dir(dir: Option<&str>) -> PathBuf {
    match dir.filter(|d| !d.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_else(ambar_client::home),
    }
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f).await.map_err(AmbarError::internal)?
}

async fn api_op(State(app): S, Json(req): Json<OpReq>) -> Response {
    if req.op == "host" {
        return reply(Err(AmbarError::invalid("Use /api/host to start a server.")));
    }
    let running = match app.start_op(&req.op) {
        Ok(r) => r,
        Err(e) => return reply(Err(e)),
    };
    let ctx = OpCtx { dir: base_dir(req.dir.as_deref()), agent: app.agent.clone(), progress: app.progress.clone() };
    let progress = app.progress.clone();
    let r = blocking(move || {
        let _running = running;
        let r = ops::dispatch(&req.op, req.args, &ctx);
        *progress.0.lock().unwrap() = None;
        r
    })
    .await;
    reply(r)
}

#[derive(Deserialize)]
struct SessionReq {
    code: String,
}

/// Trades the one-time code from the browser's address for the token.
async fn api_session(State(app): S, Json(req): Json<SessionReq>) -> Response {
    match app.trade_boot_code(&req.code) {
        Some(token) => reply(Ok(json!({"token": token}))),
        None => refuse(StatusCode::UNAUTHORIZED, "This link was used already or is too old. Reopen Ambar from its window."),
    }
}

async fn api_progress(State(app): S) -> Response {
    let p = app.progress.0.lock().unwrap().clone();
    Json(p.map(|(stage, done, total)| {
        let unit = if matches!(stage.as_str(), "upload" | "download") { "bytes" } else { "files" };
        json!({"stage": stage, "done": done, "total": total, "unit": unit})
    }))
    .into_response()
}

/// The server this computer hosts from another process (`ambar host`, started at login), if it is
/// running. Recognised by what it says about itself, not by an open port: its state file must be
/// fresh and, when this computer has joined it, the server answering must have the right id. Blocking.
fn external_host() -> Option<(PathBuf, HostConfig, crate::host::HostState)> {
    let data = crate::host::hosted_data_dir();
    if !ambar_server::Server::is_initialised(&data) {
        return None;
    }
    let cfg = crate::host::read_config(&data)?;
    let state = crate::host::read_state(&data)?;
    if state.pid == std::process::id() || crate::host::now() - state.updated > crate::host::STATE_FRESH_SECS {
        return None;
    }
    if !crate::host::is_listening(state.port) {
        return None;
    }
    let id = server_id(&data).ok()?;
    if ambar_client::servers().unwrap_or_default().iter().any(|s| s.server_id == id) {
        let info = ambar_client::admin(Some(&id)).and_then(|r| r.info()).ok()?;
        if info.server_id != id {
            return None;
        }
    }
    Some((data, cfg, state))
}

fn hosting_brief(in_app: Option<&Host>) -> Option<Value> {
    if let Some(h) = in_app {
        let s = h.summary(None);
        return Some(
            json!({"server_id": h.server.info().server_id, "data": s.data, "name": s.name, "addresses": s.addresses, "port": s.port, "mode": s.mode, "in_app": true, "other_version": false}),
        );
    }
    let (data, cfg, state) = external_host()?;
    Some(
        json!({"server_id": server_id(&data).ok(), "data": data, "name": cfg.name, "addresses": state.addresses, "port": state.port, "mode": cfg.mode, "in_app": false, "other_version": state.other_version()}),
    )
}

fn dir_size(p: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(p) else { return 0 };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_size(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

const BACKUP_DUE_SECS: i64 = 14 * 86400;
/// With a daily backup something is wrong much earlier: the disk is not plugged in any more.
const DAILY_LATE_SECS: i64 = 3 * 86400;

fn backup_due(cfg: &HostConfig, now: i64) -> bool {
    let late = |last: Option<i64>, limit| last.is_none_or(|t| now - t > limit);
    late(cfg.last_backup, BACKUP_DUE_SECS) || cfg.daily_backup.as_ref().is_some_and(|d| late(d.last, DAILY_LATE_SECS))
}

/// Everything the Settings page shows about the server this computer hosts, or null. Blocking.
fn hosting_details(in_app: Option<Arc<Host>>, error: Option<AmbarError>) -> Result<Value> {
    let data = in_app.as_ref().map(|h| h.data.clone()).unwrap_or_else(crate::host::hosted_data_dir);
    let cfg = match (ambar_server::Server::is_initialised(&data), crate::host::read_config(&data)) {
        (true, Some(cfg)) => cfg,
        _ => return Ok(if error.is_some() { json!({"running": false, "error": error}) } else { Value::Null }),
    };
    let external = if in_app.is_some() { None } else { external_host() };
    let running = in_app.is_some() || external.is_some();
    let other_version = external.as_ref().is_some_and(|(_, _, s)| s.other_version());
    let (addresses, ts) = match &in_app {
        Some(h) => {
            let s = h.summary(None);
            (s.addresses, s.tailscale)
        }
        None => (external.map(|(_, _, s)| s.addresses).unwrap_or_default(), crate::net::tailscale()),
    };
    Ok(json!({
        "data": data,
        "name": cfg.name,
        "user": cfg.user,
        "port": cfg.port,
        "mode": cfg.mode,
        "extra": cfg.extra,
        "running": running,
        "in_app": in_app.is_some(),
        "other_version": other_version,
        "addresses": addresses,
        "tailscale": {"installed": ts.installed, "running": ts.running, "dns_name": ts.dns_name, "address": ts.address().map(|a| a.to_string())},
        "size": dir_size(&data),
        "free": fs2::available_space(&data).ok(),
        "service": crate::service::status()?["installed"],
        "last_backup": cfg.last_backup,
        "backup_due": backup_due(&cfg, crate::host::now()),
        "daily_backup": crate::host::daily_backup_view(&data, &cfg),
        "discord": crate::host::discord_view(&cfg),
        "error": if running { None } else { error },
    }))
}

async fn api_start(State(app): S) -> Response {
    // The window opens at once; whether the team's server is back is known a moment later.
    let mut resumed = app.resumed.subscribe();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(15), resumed.wait_for(|r| *r)).await;
    let host = app.in_app_host();
    let host_error = app.host_error.lock().unwrap().clone();
    let r = blocking(move || {
        let ts = crate::net::tailscale();
        let hosting = hosting_brief(host.as_deref());
        // Another process runs it by now: nothing is wrong.
        let host_error = host_error.filter(|_| hosting.is_none());
        Ok(json!({
            "servers": ambar_client::servers().unwrap_or_default(),
            "workspaces": ambar_client::known_workspaces().unwrap_or_default(),
            "hosting": hosting,
            "hosting_error": host_error,
            "tailscale": {
                "installed": ts.installed,
                "running": ts.running,
                "address": ts.address().map(|a| a.to_string()),
                "dns_name": ts.dns_name,
            },
            "version": env!("CARGO_PKG_VERSION"),
        }))
    })
    .await;
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => reply(Err(e)),
    }
}

async fn api_hosting(State(app): S) -> Response {
    let host = app.in_app_host();
    let err = app.host_error.lock().unwrap().clone();
    reply(blocking(move || hosting_details(host, err)).await)
}

/// Looks at the network again now (e.g. right after Tailscale connected).
async fn api_hosting_recheck(State(app): S) -> Response {
    let host = app.in_app_host();
    let err = app.host_error.lock().unwrap().clone();
    reply(
        blocking(move || {
            if let Some(h) = &host {
                h.recheck();
            }
            hosting_details(host, err)
        })
        .await,
    )
}

#[derive(Deserialize)]
struct ServiceReq {
    install: bool,
}

/// Start `ambar host` at login, or stop doing so.
async fn api_service(State(app): S, Json(req): Json<ServiceReq>) -> Response {
    let host = app.in_app_host();
    reply(
        blocking(move || {
            let data = host.as_ref().map(|h| h.data.clone()).unwrap_or_else(crate::host::hosted_data_dir);
            if req.install { crate::service::install(&data) } else { crate::service::uninstall() }
        })
        .await,
    )
}

async fn api_pick_folder(State(app): S) -> Response {
    if app.window.load(Ordering::SeqCst) {
        // On top of the window, and blocking it.
        let (tx, rx) = tokio::sync::oneshot::channel();
        app.ask(Ask::PickFolder(tx));
        return Json(json!({"path": rx.await.ok().flatten()})).into_response();
    }
    let r = blocking(|| Ok(pick_folder())).await;
    Json(json!({"path": r.ok().flatten()})).into_response()
}

/// Without a window of ours there is no AppKit loop to show a panel from, so the system does it.
#[cfg(target_os = "macos")]
fn pick_folder() -> Option<String> {
    let script = "POSIX path of (choose folder)";
    let out = std::process::Command::new(crate::net::system_exe("osascript")).args(["-e", script]).output().ok()?;
    let path = String::from_utf8(out.stdout).ok()?;
    let path = path.trim_end_matches('\n');
    let path = if path.len() > 1 { path.trim_end_matches('/') } else { path };
    (out.status.success() && !path.is_empty()).then(|| path.to_string())
}

#[cfg(windows)]
fn pick_folder() -> Option<String> {
    rfd::FileDialog::new().set_title("Choose a folder").pick_folder().map(|p| p.display().to_string())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn pick_folder() -> Option<String> {
    None
}

#[derive(Deserialize)]
struct HostReq {
    #[serde(default)]
    data: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    user: Option<String>,
    #[serde(default)]
    mode: Option<Mode>,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    extra: Option<Vec<String>>,
    #[serde(default)]
    password: Option<ambar_core::model::Secret>,
}

/// Starts hosting in this process, or changes the mode of the server this computer already hosts.
async fn api_host(State(app): S, Json(req): Json<HostReq>) -> Response {
    let running = match app.start_op("host") {
        Ok(r) => r,
        Err(e) => return reply(Err(e)),
    };
    // In a task of its own: it is finished, and holds what it holds, even if the page goes away.
    let task = tokio::spawn(async move {
        let _running = running;
        let _one = app.host_lock.lock().await;
        change_hosting(&app, req).await
    });
    reply(task.await.unwrap_or_else(|e| Err(AmbarError::internal(e))))
}

/// The caller holds `host_lock`.
async fn change_hosting(app: &Arc<App>, req: HostReq) -> Result<Value> {
    // Already hosting here: apply the change right away.
    if let Some(host) = app.in_app_host() {
        return blocking(move || {
            if req.mode.is_some() || req.extra.is_some() {
                host.reconfigure(req.mode, req.extra)?;
            }
            own_entry(&host.server.info().server_id, None)
        })
        .await;
    }
    // Hosted by another process (started at login): it re-reads host.json within 30 seconds.
    if req.data.is_none() {
        let (mode, extra) = (req.mode, req.extra.clone());
        let external = blocking(move || {
            let Some((data, _, _)) = external_host() else { return Ok(None) };
            if mode.is_some() || extra.is_some() {
                crate::host::update_config(&data, |c| {
                    if let Some(m) = mode {
                        c.mode = m;
                    }
                    if let Some(e) = extra {
                        c.extra = e;
                    }
                })?;
            }
            own_entry(&server_id(&data)?, None).map(Some)
        })
        .await;
        if let Some(entry) = external? {
            return Ok(entry);
        }
    }
    let opts = HostOptions {
        data: req.data.filter(|d| !d.is_empty()).map(PathBuf::from),
        name: req.name.filter(|n| !n.trim().is_empty()),
        user: req.user.filter(|n| !n.trim().is_empty()),
        port: req.port,
        mode: req.mode,
        extra: req.extra,
        password: req.password,
    };
    match start_hosting(app, opts).await {
        Ok((host, joined)) => blocking(move || own_entry(&host.server.info().server_id, joined)).await,
        Err(e) => {
            // The page shows the latest reason, not the one from when the app opened.
            if let Some(old) = app.host_error.lock().unwrap().as_mut() {
                *old = e.clone();
            }
            Err(e)
        }
    }
}

fn server_id(data: &Path) -> Result<String> {
    let v: Value = serde_json::from_slice(&std::fs::read(data.join("server.json"))?)?;
    v["id"].as_str().map(String::from).ok_or_else(|| AmbarError::internal("server.json has no id"))
}

/// `App::starting` for as long as it lives.
struct Starting(Arc<App>);

impl Drop for Starting {
    fn drop(&mut self) {
        self.0.starting.store(false, Ordering::SeqCst);
        self.0.changed.notify_one();
    }
}

/// Runs a server inside this process and joins this computer to it. Marks it to be resumed when the
/// app opens. Returns once the server listens, or with the reason it cannot. The caller holds `host_lock`.
async fn start_hosting(app: &Arc<App>, opts: HostOptions) -> Result<(Arc<Host>, Option<ambar_core::model::ServerEntry>)> {
    app.not_ending()?;
    app.starting.store(true, Ordering::SeqCst);
    let _starting = Starting(app.clone());
    stop_hosting(app).await;
    let host = blocking(move || Host::prepare_with(opts, Some(true))).await?;
    app.not_ending()?;
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<()>();
    let runner = host.clone();
    let watcher = app.clone();
    let mut task = tokio::spawn(async move {
        let stop = async {
            let _ = rx.await;
        };
        let r = runner.clone().run_ready(stop, |_| {}, Some(ready_tx)).await;
        if let Err(e) = &r {
            // Stopped on its own while the app hosts it: show why, and stop showing it as running.
            let mut g = watcher.hosting.lock().unwrap();
            if g.as_ref().is_some_and(|h| Arc::ptr_eq(&h.host, &runner)) {
                eprintln!("Ambar server stopped: {}", e.message);
                *g = None;
                *watcher.host_error.lock().unwrap() = Some(e.clone());
            }
        }
        r
    });
    if ready_rx.await.is_err() {
        // It never listened: the task has ended with the reason.
        return Err(match (&mut task).await {
            Ok(Err(e)) => e,
            Ok(Ok(())) => AmbarError::internal("The server stopped before it listened."),
            Err(e) => AmbarError::internal(e),
        });
    }
    *app.hosting.lock().unwrap() = Some(Hosting { host: host.clone(), stop: Some(tx), task: Some(task) });
    // The end may have stopped waiting for us, and then nobody else stops this server.
    if let Err(e) = app.not_ending() {
        stop_hosting(app).await;
        return Err(e);
    }
    let h2 = host.clone();
    match blocking(move || h2.join_self()).await {
        Ok(joined) => {
            *app.host_error.lock().unwrap() = None;
            Ok((host, joined))
        }
        Err(e) => {
            stop_hosting(app).await;
            Err(e)
        }
    }
}

/// For the end of the app: a server that is just being started is stopped too (or never starts).
async fn end_hosting(app: &Arc<App>) {
    let _one = tokio::time::timeout(std::time::Duration::from_secs(20), app.host_lock.lock()).await.ok();
    stop_hosting(app).await;
}

/// Stops the server this app hosts, if any, and waits for it (at most 10 seconds). The caller holds
/// `host_lock`.
async fn stop_hosting(app: &Arc<App>) {
    let hosting = app.hosting.lock().unwrap().take();
    if let Some(mut h) = hosting {
        if let Some(stop) = h.stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = h.task.take() {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(10), task).await;
        }
    }
}

/// When the app opens: start the server again if it was hosted from the app and no other process
/// on this computer runs it. Returns whether the app hosts it now.
async fn resume_hosting(app: &Arc<App>) -> bool {
    let _one = app.host_lock.lock().await;
    let data = crate::host::hosted_data_dir();
    let d2 = data.clone();
    let wanted = blocking(move || {
        let Some(cfg) = crate::host::read_config(&d2) else { return Ok(false) };
        Ok(cfg.gui && ambar_server::Server::is_initialised(&d2) && external_host().is_none())
    })
    .await;
    if !wanted.unwrap_or(false) {
        return false;
    }
    // The app does not end halfway through; if it is about to end, wait for how that turns out.
    let _running = loop {
        match app.start_op("host") {
            Ok(r) => break r,
            Err(_) if app.ended() => return false,
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
        }
    };
    let opts = HostOptions { data: Some(data), ..Default::default() };
    match start_hosting(app, opts).await {
        Ok(_) => true,
        Err(e) => {
            eprintln!("Could not start your team's server again: {}", e.message);
            *app.host_error.lock().unwrap() = Some(e);
            false
        }
    }
}

/// This computer's entry for the server it hosts.
fn own_entry(server_id: &str, joined: Option<ambar_core::model::ServerEntry>) -> Result<Value> {
    if let Some(j) = joined {
        return Ok(serde_json::to_value(j)?);
    }
    let entry = ambar_client::servers()?.into_iter().find(|s| s.server_id == server_id).ok_or_else(|| {
        AmbarError::new(Code::NotFound, "This computer is not joined to its own server.").hint("Restart Ambar; it joins automatically.")
    })?;
    Ok(serde_json::to_value(entry)?)
}

// ───────────────────────────── the app itself (DESIGN §13) ─────────────────────────────

async fn api_app(State(app): S) -> Response {
    let (installed, can_install) = blocking(|| Ok(crate::setup::state())).await.unwrap_or_default();
    Json(json!({
        "window": app.window.load(Ordering::SeqCst),
        "installed": installed,
        "can_install": can_install,
        "version": env!("CARGO_PKG_VERSION"),
        "hosting": app.in_app_host().is_some(),
        "link": *app.link.lock().unwrap(),
    }))
    .into_response()
}

/// Hands over the pending link, once.
async fn api_app_link(State(app): S) -> Response {
    let link = app.link.lock().unwrap().take();
    Json(json!({"link": link})).into_response()
}

#[derive(Deserialize)]
struct FocusReq {
    #[serde(default)]
    link: Option<String>,
}

/// From a second start of the app (see `instance.rs`), which ends when this has said yes. Otherwise
/// it waits for this app to end, and takes its place.
async fn api_app_focus(State(app): S, Json(req): Json<FocusReq>) -> Response {
    if let Some(link) = req.link.as_deref().and_then(instance::valid_link) {
        *app.link.lock().unwrap() = Some(link);
    }
    if !app.ask(Ask::Focus) {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(ops::envelope(&Err(closing_error())))).into_response();
    }
    reply(Ok(json!({})))
}

#[derive(Deserialize)]
struct InstallReq {
    #[serde(default)]
    remove: bool,
}

async fn api_app_install(State(app): S, req: Option<Json<InstallReq>>) -> Response {
    let running = match app.start_op("setup") {
        Ok(r) => r,
        Err(e) => return reply(Err(e)),
    };
    let remove = req.is_some_and(|r| r.remove);
    reply(
        blocking(move || {
            let _running = running;
            crate::setup::run_from_app(remove)
        })
        .await,
    )
}

#[derive(Deserialize)]
struct UrlReq {
    url: String,
}

async fn api_app_external(Json(req): Json<UrlReq>) -> Response {
    reply(open_external(&req.url).map(|()| json!({})))
}

const EXTERNAL_HOSTS: &[&str] = &["tailscale.com", "login.tailscale.com", "github.com"];

/// The address, if the app may open it in the browser. Whatever could be read in two ways (user
/// names, ports, backslashes, spaces) is refused, so there is nothing for a parser to disagree about.
fn external_url(url: &str) -> Option<&str> {
    let plain = url.len() <= 2048 && url.bytes().all(|b| b.is_ascii_graphic() && !br#""'<>\^`{|}"#.contains(&b));
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    (plain && EXTERNAL_HOSTS.contains(&host)).then_some(url)
}

pub fn open_external(url: &str) -> Result<()> {
    let url = external_url(url).ok_or_else(|| {
        AmbarError::new(Code::Forbidden, "The app opens only pages of Tailscale and GitHub in the browser.")
            .hint("Copy the address and open it yourself.")
    })?;
    if std::env::var_os("AMBAR_NO_BROWSER").is_none() {
        open_browser(url);
    }
    Ok(())
}

#[derive(Deserialize)]
struct NotifyReq {
    title: String,
    #[serde(default)]
    body: String,
}

/// Only while the person is not looking at the window; `shown` tells.
async fn api_app_notify(State(app): S, Json(req): Json<NotifyReq>) -> Response {
    let clean = |s: String| s.chars().filter(|c| !c.is_control() || *c == '\n').take(250).collect::<String>();
    let wanted = app.window.load(Ordering::SeqCst) && !app.focused.load(Ordering::SeqCst) && !req.title.trim().is_empty();
    let shown = wanted && app.ask(Ask::Notify { title: clean(req.title), body: clean(req.body) });
    reply(Ok(json!({"shown": shown})))
}

#[derive(Deserialize, Default, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum UpdateDo {
    /// Ask GitHub if that was long ago.
    #[default]
    Look,
    LookNow,
    Install,
    Restart,
    Set,
}

#[derive(Deserialize)]
struct UpdateReq {
    #[serde(default, rename = "do")]
    what: UpdateDo,
    #[serde(default)]
    auto: Option<bool>,
}

async fn api_app_update(State(app): S, Json(req): Json<UpdateReq>) -> Response {
    // Without an instance (`--no-browser`) somebody else started this process and knows its address.
    let can_restart = !app.secret.is_empty();
    let running = match req.what {
        UpdateDo::Install => match app.start_op("update") {
            Ok(r) => r,
            Err(e) => return reply(Err(e)),
        },
        UpdateDo::Restart if !can_restart => {
            return reply(Err(AmbarError::invalid("Stop Ambar where you started it, then start it again.")));
        }
        UpdateDo::Restart => {
            app.relaunch.store(true, Ordering::SeqCst);
            app.ask(Ask::Quit);
            return reply(Ok(json!({})));
        }
        _ => None,
    };
    let progress = app.progress.clone();
    let r = blocking(move || {
        let _running = running;
        match req.what {
            UpdateDo::LookNow => crate::update::look(true)?,
            UpdateDo::Install => {
                let r = crate::update::install(&*progress);
                *progress.0.lock().unwrap() = None;
                r?;
            }
            UpdateDo::Set => {
                if let Some(auto) = req.auto {
                    crate::update::set_auto(auto)?;
                }
            }
            // By itself: no connection is no news.
            UpdateDo::Look | UpdateDo::Restart => {
                let _ = crate::update::look(false);
            }
        }
        let mut v = crate::update::view();
        v["can_restart"] = json!(can_restart);
        Ok(v)
    })
    .await;
    reply(r)
}

async fn api_app_quit(State(app): S) -> Response {
    app.ask(Ask::Quit);
    reply(Ok(json!({})))
}

#[derive(Deserialize)]
struct OpenReq {
    path: String,
    #[serde(default)]
    mode: OpenMode,
}

#[derive(Deserialize, Default, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum OpenMode {
    /// Show it in the file manager.
    #[default]
    Folder,
    /// Open it with its default program, if it is of a kind that only holds data.
    File,
}

/// Files a double click may open. Teammates submit them, so nothing here is a program, script,
/// shortcut, web page (also svg) or installer: Windows itself runs none of these.
///
/// The editor that opens them may run code of the project: an Unreal project has modules and build
/// steps, a Godot scene can hold tool scripts, a Blender file scripts. That is accepted, not
/// overlooked. Opening the project one works on is a deliberate act, and its editor runs the
/// team's code however it is started.
const OPENABLE: &[&str] = &[
    "uasset", "umap", "uproject", "unity", "prefab", "tscn", "tres", "blend", "fbx", "obj", "glb", "gltf", "stl", "png", "jpg", "jpeg",
    "gif", "bmp", "tga", "tif", "tiff", "webp", "exr", "hdr", "dds", "psd", "psb", "kra", "wav", "mp3", "ogg", "flac", "mp4", "mov", "txt",
    "md", "json", "csv", "ini", "log", "yaml", "yml", "c", "cpp", "h", "hpp", "cs", "gd", "hlsl", "usf", "ush", "shader",
];

/// Whether a file (its path below the workspace) may be opened. Names no Ambar project can hold are
/// not: `a.txt:stream`, or a trailing dot or space, which some parts of Windows drop.
fn openable(path: &str) -> bool {
    let path = path.replace('\\', "/");
    let ext = Path::new(&path).extension().and_then(|e| e.to_str()).unwrap_or_default();
    ambar_core::paths::normalize(&path).is_ok() && OPENABLE.iter().any(|o| ext.eq_ignore_ascii_case(o))
}

async fn api_open(Json(req): Json<OpenReq>) -> Response {
    reply(blocking(move || open_inside_workspace(Path::new(&req.path), req.mode)).await)
}

/// Shows a file, or opens it if that is safe; only one inside a workspace this computer knows.
fn open_inside_workspace(p: &Path, mode: OpenMode) -> Result<Value> {
    if !p.is_absolute() {
        return Err(AmbarError::invalid("An absolute path is needed."));
    }
    let real = p.canonicalize().map_err(|_| AmbarError::new(Code::NotFound, format!("{} does not exist.", p.display())))?;
    // `real` has every link and short name resolved: what is checked here is what opens.
    let below = |root: PathBuf| real.strip_prefix(root.canonicalize().ok()?).ok().map(Path::to_path_buf);
    let in_workspace = ambar_client::known_workspaces()?.into_iter().find_map(|w| below(PathBuf::from(w.root)));
    // The server's own data folder (Settings > Hosting) may be shown too, but nothing in it opened.
    if in_workspace.is_none() && below(crate::host::hosted_data_dir()).is_none() {
        return Err(AmbarError::new(Code::Forbidden, "Only files inside your Ambar workspaces or server folder can be shown."));
    }
    let open = mode == OpenMode::File && real.is_file() && in_workspace.is_some_and(|p| p.to_str().is_some_and(openable));
    // Without a desktop (tests) the answer is all there is.
    let headless = std::env::var_os("AMBAR_NO_BROWSER").is_some();
    if open && (headless || open_file(&real)) {
        return Ok(json!({"opened": "file"}));
    }
    if !headless {
        reveal(&real)?;
    }
    Ok(json!({"opened": "folder"}))
}

/// Opens a file with its default program; false if there is none.
fn open_file(p: &Path) -> bool {
    let p = plain_path(p);
    #[cfg(windows)]
    return crate::win::open_file(&p);
    #[cfg(not(windows))]
    {
        let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        std::process::Command::new(crate::net::system_exe(opener)).arg(&p).status().is_ok_and(|s| s.success())
    }
}

/// A canonical path in the form people and Explorer know: without the `\\?\` prefix.
fn plain_path(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        p.to_path_buf()
    }
}

/// Shows a file in the system file manager; `p` should be canonical (the path that was checked).
pub fn reveal(p: &Path) -> Result<()> {
    use std::process::Command;
    let p = plain_path(p);
    let r = if cfg!(windows) {
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut c = Command::new(crate::net::system_exe("explorer"));
        #[cfg(windows)]
        {
            // Explorer splits its arguments on commas itself, so the path goes in quotes, passed
            // verbatim (Windows file names cannot contain quotes).
            use std::os::windows::process::CommandExt;
            c.raw_arg(format!("/select,\"{}\"", p.display()));
        }
        c.spawn()
    } else if cfg!(target_os = "macos") {
        Command::new(crate::net::system_exe("open")).arg("-R").arg(&p).spawn()
    } else {
        let dir = if p.is_dir() { p.as_path() } else { p.parent().unwrap_or(&p) };
        Command::new(crate::net::system_exe("xdg-open")).arg(dir).spawn()
    };
    r.map(|_| ()).map_err(AmbarError::from)
}

#[derive(Deserialize)]
struct FileQuery {
    dir: String,
    path: String,
    #[serde(default)]
    change: Option<u64>,
}

async fn api_file(State(app): S, Query(q): Query<FileQuery>) -> Response {
    let Some(ct) = image_type(&q.path) else {
        return (StatusCode::UNSUPPORTED_MEDIA_TYPE, "previews are for images only").into_response();
    };
    let agent = app.agent.clone();
    let r = blocking(move || {
        let ctx = OpCtx::new(PathBuf::from(&q.dir), agent);
        let ws = ctx.workspace()?;
        let path = ambar_core::paths::normalize(&q.path.replace('\\', "/"))?;
        let size = match q.change {
            None => local_preview_size(ws.root(), &path)?,
            Some(n) => submitted_size(&ws, &path, n)?,
        };
        if size > MAX_PREVIEW {
            return Err(AmbarError::invalid("too large to preview"));
        }
        ws.read_file(&path, q.change)
    })
    .await;
    match r {
        Ok(bytes) => ([(header::CONTENT_TYPE, ct)], Body::from(bytes)).into_response(),
        Err(e) => {
            let status = StatusCode::from_u16(e.code.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            (status, Json(ops::envelope(&Err(e)))).into_response()
        }
    }
}

#[derive(Deserialize)]
struct ThumbQuery {
    dir: String,
    path: String,
    /// A change number: the file as of that change instead of the working copy.
    #[serde(default)]
    rev: Option<u64>,
}

/// A small picture of a file: an image as it is, or the thumbnail inside an Unreal asset.
async fn api_thumb(State(app): S, Query(q): Query<ThumbQuery>) -> Response {
    let agent = app.agent.clone();
    let r = blocking(move || {
        let ws = OpCtx::new(PathBuf::from(&q.dir), agent).workspace()?;
        let path = ambar_core::paths::normalize(&q.path.replace('\\', "/"))?;
        let none = || AmbarError::new(Code::NotFound, format!("{path} has no picture."));
        let ext = Path::new(&path).extension().unwrap_or_default().to_ascii_lowercase();
        let image = image_type(&path);
        let asset = ext == "uasset" || ext == "umap";
        if image.is_none() && !asset {
            return Err(none());
        }
        let size = match q.rev {
            None => local_preview_size(ws.root(), &path)?,
            Some(n) => submitted_size(&ws, &path, n)?,
        };
        match image {
            // An older asset is downloaded whole; on disk, reading the start of it is enough.
            _ if size > MAX_PREVIEW && (image.is_some() || q.rev.is_some()) => Err(none()),
            Some(ct) => Ok((ct, ws.read_file(&path, q.rev)?)),
            None if q.rev.is_some() => crate::thumb::in_bytes(&ws.read_file(&path, q.rev)?).ok_or_else(none),
            None => crate::thumb::read(&ambar_core::paths::to_disk(ws.root(), &path))?.ok_or_else(none),
        }
    })
    .await;
    match r {
        Ok((ct, bytes)) => ([(header::CONTENT_TYPE, ct)], Body::from(bytes)).into_response(),
        Err(e) => {
            let status = StatusCode::from_u16(e.code.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            (status, Json(ops::envelope(&Err(e)))).into_response()
        }
    }
}

/// The size of a working-copy file that may be previewed: a regular file, reached without links.
fn local_preview_size(root: &Path, path: &str) -> Result<u64> {
    let file = ambar_core::paths::to_disk(root, path);
    let not_found = || AmbarError::new(Code::NotFound, format!("{path} is not on disk."));
    let meta = std::fs::symlink_metadata(&file).map_err(|_| not_found())?;
    if !meta.is_file() {
        return Err(AmbarError::new(Code::Forbidden, format!("{path} is a link or not a file; it is not previewed.")));
    }
    // A linked folder on the way out of the workspace counts as a link too.
    let real = file.canonicalize().map_err(|_| not_found())?;
    if !root.canonicalize().is_ok_and(|r| real.starts_with(r)) {
        return Err(AmbarError::new(Code::Forbidden, format!("{path} is outside the workspace; it is not previewed.")));
    }
    Ok(meta.len())
}

/// The size of a file as of a submitted change, asked before anything is downloaded.
fn submitted_size(ws: &ambar_client::Workspace, path: &str, change: u64) -> Result<u64> {
    let not_there = || AmbarError::new(Code::NotFound, format!("{path} did not exist as of change {change}."));
    let rev = ws.history(Some(path), Some(1), Some(change.saturating_add(1)))?.into_iter().next().ok_or_else(not_there)?;
    let key = ambar_core::paths::key(path);
    let f = ws.show(rev.change)?.changed.into_iter().find(|f| ambar_core::paths::key(&f.path) == key).ok_or_else(not_there)?;
    Ok(f.size)
}

pub fn rand_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::fill(&mut buf[..]);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/api/session", post(api_session))
        .route("/api/op", post(api_op))
        .route("/api/progress", get(api_progress))
        .route("/api/start", get(api_start))
        .route("/api/pick-folder", post(api_pick_folder))
        .route("/api/host", post(api_host))
        .route("/api/hosting", get(api_hosting))
        .route("/api/hosting/recheck", post(api_hosting_recheck))
        .route("/api/service", post(api_service))
        .route("/api/open", post(api_open))
        .route("/api/file", get(api_file))
        .route("/api/thumb", get(api_thumb))
        .route("/api/app", get(api_app))
        .route("/api/app/link", post(api_app_link))
        .route("/api/app/focus", post(api_app_focus))
        .route("/api/app/install", post(api_app_install))
        .route("/api/app/external", post(api_app_external))
        .route("/api/app/notify", post(api_app_notify))
        .route("/api/app/update", post(api_app_update))
        .route("/api/app/quit", post(api_app_quit))
        .fallback(get(asset))
        .layer(axum::middleware::from_fn_with_state(app.clone(), guard))
        .layer(axum::extract::DefaultBodyLimit::max(4 << 20))
        .with_state(app)
}

pub fn open_browser(url: &str) {
    // Tests look at what would be opened.
    #[cfg(debug_assertions)]
    if let Some(file) = std::env::var_os("AMBAR_TEST_BROWSER") {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(file).unwrap();
        writeln!(f, "{url}").unwrap();
        return;
    }
    use std::process::{Command, Stdio};
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new(crate::net::system_exe("rundll32"));
        c.args(["url.dll,FileProtocolHandler", url]);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = Command::new(crate::net::system_exe("open"));
        c.arg(url);
        c
    } else {
        let mut c = Command::new(crate::net::system_exe("xdg-open"));
        c.arg(url);
        c
    };
    let _ = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

/// Opens the app and returns when it ends. Without `show` (or with `AMBAR_NO_BROWSER`) only the
/// backend runs, and its address is printed.
pub fn run(port: u16, show: bool, agent: Option<String>) -> Result<()> {
    launch(port, show, agent, None)
}

/// Opens the app with an `ambar://` link; a link it may not act on is dropped.
pub fn open_link(link: &str, agent: Option<String>) -> Result<()> {
    launch(0, true, agent, instance::valid_link(link))
}

/// What the terminal or the system says to the program. Kept for the whole run: between two waits
/// nothing is missed.
struct Signals {
    #[cfg(windows)]
    ctrl_c: Option<tokio::signal::windows::CtrlC>,
    #[cfg(windows)]
    close: Option<tokio::signal::windows::CtrlClose>,
    #[cfg(windows)]
    shutdown: Option<tokio::signal::windows::CtrlShutdown>,
    #[cfg(unix)]
    ctrl_c: Option<tokio::signal::unix::Signal>,
    #[cfg(unix)]
    term: Option<tokio::signal::unix::Signal>,
}

/// One that could not be set up never comes.
macro_rules! arrives {
    ($s:expr) => {
        async {
            let come = match &mut $s {
                Some(s) => s.recv().await.is_some(),
                None => false,
            };
            if !come {
                std::future::pending::<()>().await;
            }
        }
    };
}

impl Signals {
    /// Inside the runtime.
    fn new() -> Self {
        #[cfg(windows)]
        {
            use tokio::signal::windows as w;
            Signals { ctrl_c: w::ctrl_c().ok(), close: w::ctrl_close().ok(), shutdown: w::ctrl_shutdown().ok() }
        }
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            Signals { ctrl_c: signal(SignalKind::interrupt()).ok(), term: signal(SignalKind::terminate()).ok() }
        }
    }

    /// Waits for the next one; true for Ctrl-C.
    async fn next(&mut self) -> bool {
        #[cfg(windows)]
        tokio::select! {
            () = arrives!(self.ctrl_c) => true,
            () = arrives!(self.close) => false,
            () = arrives!(self.shutdown) => false,
        }
        #[cfg(unix)]
        tokio::select! {
            () = arrives!(self.ctrl_c) => true,
            () = arrives!(self.term) => false,
        }
    }
}

/// The port given, else the last one (the page keeps its settings per address), else any.
async fn listen(port: u16, last: u16) -> Result<tokio::net::TcpListener> {
    use tokio::net::TcpListener;
    if port == 0
        && last >= 1024
        && let Ok(l) = TcpListener::bind(("127.0.0.1", last)).await
    {
        return Ok(l);
    }
    TcpListener::bind(("127.0.0.1", port)).await.map_err(|e| AmbarError::internal(format!("Cannot open the app on port {port}: {e}")))
}

/// For the page to get the answer to its last request, e.g. to *Quit*.
const LAST_ANSWERS: std::time::Duration = std::time::Duration::from_secs(2);

fn launch(port: u16, show: bool, agent: Option<String>, link: Option<String>) -> Result<()> {
    crate::update::remember_self();
    let show = show && std::env::var_os("AMBAR_NO_BROWSER").is_none();
    let home = ambar_client::home();
    let instance = match show {
        true => match instance::start(&home, link.as_deref())? {
            Some(i) => Some(i),
            None => {
                println!("Ambar is open already.");
                return Ok(());
            }
        },
        false => None,
    };
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().map_err(AmbarError::from)?;
    let mut prefs = Prefs::load(&home);
    let listener = rt.block_on(listen(port, if show { prefs.port } else { 0 }))?;
    let port = listener.local_addr()?.port();
    let secret = instance.as_ref().map(|i| i.secret.clone()).unwrap_or_default();
    let app = Arc::new(App::new(port, agent, secret, link));
    let mut stop = app.stop.subscribe();
    let mut signals = {
        let _in = rt.enter();
        Signals::new()
    };
    let end = app.clone();
    rt.spawn(async move {
        loop {
            if end.signal(signals.next().await) {
                std::process::exit(130);
            }
        }
    });
    let server = axum::serve(listener, router(app.clone())).with_graceful_shutdown(async move {
        let _ = stop.wait_for(|s| *s).await;
    });

    let server = rt.spawn(async move { server.await });
    let finish = || {
        app.end();
        // Later starts wait for the lock from here on.
        if let Some(i) = &instance {
            i.retire();
        }
        rt.block_on(end_hosting(&app));
    };
    let resuming = app.clone();
    let resume = async move {
        let hosting = resume_hosting(&resuming).await;
        resuming.resumed.send_replace(true);
        hosting
    };

    if !show {
        // The console line keeps working for the whole run.
        let url = format!("{}/#token={}", app.origin(), app.token);
        if rt.block_on(resume) {
            println!("Ambar is running at {url}  (your team's server is running too; closing this window stops it)");
        } else {
            println!("Ambar is running at {url}  (close this window to stop)");
        }
        rt.block_on(until_quit(&app, false));
        finish();
        let _ = rt.block_on(async { tokio::time::timeout(LAST_ANSWERS, server).await });
        rt.shutdown_timeout(std::time::Duration::from_secs(1));
        return Ok(());
    }

    if prefs.port != port {
        prefs.port = port;
        prefs.save(&home);
    }
    rt.spawn(resume);
    if let Some(i) = &instance {
        i.publish(port)?;
    }
    if cfg!(debug_assertions) {
        println!("Ambar is running at {}/#token={}", app.origin(), app.token);
    }

    #[cfg(any(windows, target_os = "macos"))]
    let no_window = match crate::window::unavailable() {
        None => {
            println!("Ambar is open in its own window. Closing this terminal closes it too.");
            crate::window::run(app.clone(), &home, rt.handle(), finish).err().map(|e| e.message)
        }
        why => why,
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let no_window = Some(String::new());

    if let Some(why) = no_window {
        in_browser(&app, &rt, &why);
    }
    finish();
    let _ = rt.block_on(async { tokio::time::timeout(LAST_ANSWERS, server).await });
    // Second starts may take over from here; an operation the person chose to stop is not waited for.
    drop(instance);
    rt.shutdown_timeout(std::time::Duration::from_secs(1));
    if app.relaunch.load(Ordering::SeqCst) {
        crate::update::relaunch();
    }
    Ok(())
}

/// The app in the default browser, until Ctrl-C, *Quit* in the page or the end of the terminal.
fn in_browser(app: &Arc<App>, rt: &tokio::runtime::Runtime, why: &str) {
    #[cfg(windows)]
    crate::win::ensure_console();
    if !why.is_empty() {
        println!("Ambar opens in your browser, because {why}.");
    }
    println!("Ambar is running at {}  (close this window to stop)", app.origin());
    open_browser(&app.boot_url());
    rt.block_on(until_quit(app, true));
}

/// Without a window: until *Quit* or Ctrl-C, and until a running submit or sync has finished. A
/// second Ctrl-C does not wait. With `browser`, a second start opens the page again, and the app stays.
async fn until_quit(app: &Arc<App>, browser: bool) {
    let shell = Arc::downgrade(app);
    app.set_shell(false, move |a| {
        let Some(app) = shell.upgrade() else { return false };
        match a {
            Ask::Focus => {
                app.set_closing(false);
                app.focus_seen();
                if browser {
                    open_browser(&app.boot_url());
                }
                true
            }
            Ask::Quit => {
                app.set_closing(true);
                true
            }
            Ask::Notify { .. } | Ask::PickFolder(_) => false,
        }
    });
    loop {
        let idle = app.running.lock().unwrap().is_empty();
        if (idle || app.gate.lock().unwrap().forced) && app.try_end() {
            return;
        }
        app.changed.notified().await;
    }
}

/// For the tests of window.rs.
#[cfg(all(test, any(windows, target_os = "macos")))]
pub fn test_app_for_window() -> Arc<App> {
    Arc::new(App::new(1, None, String::new(), None))
}

#[cfg(all(test, any(windows, target_os = "macos")))]
impl App {
    pub fn test_op(self: &Arc<Self>, op: &str) -> impl Drop + use<> {
        self.start_op(op).unwrap().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_windows_would_run_is_opened() {
        // Projects and scenes are on the list on purpose, though their editors run the project's code.
        for ok in ["Hero.uasset", "Content/L_Main.UMAP", r"Art\a b.png", "G.uproject", "x.tar.json", "ünlü.psd", "exe.txt"] {
            assert!(openable(ok), "{ok}");
        }
        let kinds = "exe bat cmd com ps1 psm1 vbs vbe js jse wsf wsh hta msi msp scr pif cpl dll lnk url website scf reg jar py pyw \
                     sh command app html htm svg xml chm hlp iso vhd appref-ms application msc inf settingcontent-ms library-ms zip \
                     docm xlsm uplugin godot";
        for k in kinds.split_whitespace() {
            assert!(!openable(&format!("a.{k}")) && !openable(&format!("a.png.{}", k.to_uppercase())), "{k}");
        }
        let odd = [
            "a.exe.",
            "a.exe ",
            "a.png.",
            "a.png ",
            "a.png:x.exe",
            "a.exe:x.png",
            "a.png::$DATA",
            "a.exe::$DATA",
            "../a.png",
            "/a.png",
            "C:/a.png",
            "",
            "png",
            ".png",
            "a",
            "a.png/",
            "con.png",
            "a.png\0.exe",
            "a.\u{202e}gnp.exe",
            "a.pn\u{ff47}",
        ];
        for bad in odd {
            assert!(!openable(bad), "{bad:?}");
        }
    }

    #[test]
    fn previews_are_images_only() {
        assert_eq!(image_type("a/B.PNG"), Some("image/png"));
        assert!(image_type("x.svg").is_none() && image_type("x.html").is_none() && image_type("x").is_none());
        assert!(eq_ct(b"abc", b"abc") && !eq_ct(b"abc", b"abd") && !eq_ct(b"ab", b"abc"));
    }

    #[test]
    fn boot_code_is_single_use_and_short_lived() {
        let app = App::new(1, None, String::new(), None);
        assert!(app.trade_boot_code("anything").is_none(), "no code made yet");
        let code = app.new_boot_code();
        assert!(app.trade_boot_code("wrong").is_none());
        assert_eq!(app.trade_boot_code(&code).as_deref(), Some(app.token.as_str()));
        assert!(app.trade_boot_code(&code).is_none(), "used once already");
        let code = app.new_boot_code();
        let old = std::time::Instant::now().checked_sub(BOOT_CODE_LIFE + std::time::Duration::from_secs(1));
        if let Some(old) = old {
            app.boot_code.lock().unwrap().as_mut().unwrap().1 = old;
            assert!(app.trade_boot_code(&code).is_none(), "expired");
        }
    }

    #[test]
    fn external_pages_are_from_the_list() {
        for ok in
            ["https://tailscale.com/download", "https://login.tailscale.com", "https://github.com/a/b?c=d#e", "https://tailscale.com?x"]
        {
            assert_eq!(external_url(ok), Some(ok));
        }
        for bad in [
            "http://tailscale.com/",
            "HTTPS://tailscale.com",
            "https://tailscale.com.evil.example/",
            "https://evil.example/tailscale.com",
            "https://tailscale.com@evil.example/",
            "https://evil.example@tailscale.com/",
            "https://evil.example\\@tailscale.com/",
            "https://tailscale.com:8443/",
            "https://www.tailscale.com/",
            "https://tailscale.com\\evil",
            "https://github.com/a b",
            "https://github.com/\"x",
            "https:///github.com",
            "file:///c:/windows",
            "javascript:alert(1)",
            "https://github.com/\n",
            "",
        ] {
            assert_eq!(external_url(bad), None, "{bad}");
        }
    }

    #[test]
    fn operations_that_write_hold_the_app_open() {
        let app = Arc::new(App::new(1, None, String::new(), None));
        assert!(app.start_op("status").unwrap().is_none());
        assert!(LOOKING.iter().all(|op| !["submit", "sync", "revert", "edit"].contains(op)));
        let op = app.start_op("submit").unwrap();
        assert_eq!(app.running.lock().unwrap().len(), 1);
        app.closing.store(true, Ordering::SeqCst);
        assert!(app.start_op("sync").is_err());
        assert!(app.start_op("status").is_ok());
        drop(op);
        assert!(app.running.lock().unwrap().is_empty());
    }

    fn test_app() -> Arc<App> {
        Arc::new(App::new(1, None, "s".into(), None))
    }

    fn run_async<T>(f: impl Future<Output = T>) -> T {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        rt.block_on(async { tokio::time::timeout(std::time::Duration::from_secs(10), f).await.expect("it hangs") })
    }

    /// A shell that only notes what it gets.
    fn noting(app: &App, window: bool) -> std::sync::mpsc::Receiver<&'static str> {
        let (tx, rx) = std::sync::mpsc::channel();
        app.set_shell(window, move |a| {
            tx.send(match a {
                Ask::Focus => "focus",
                Ask::Quit => "quit",
                _ => "other",
            })
            .is_ok()
        });
        rx
    }

    #[test]
    fn a_second_start_is_delivered_or_refused() {
        let app = test_app();
        let got = noting(&app, true);
        assert!(!app.try_end(), "nobody wants to quit");
        app.set_closing(true);
        // Told that the app is open: it must not end before the window has seen that.
        assert!(app.ask(Ask::Focus));
        assert!(!app.try_end());
        app.set_closing(false);
        app.focus_seen();
        assert!(!app.try_end(), "opened again");
        app.set_closing(true);
        assert!(app.try_end() && app.ended() && *app.stop.borrow());
        assert!(!app.ask(Ask::Focus), "refused from now on");
        assert_eq!(got.try_iter().collect::<Vec<_>>(), ["focus"]);
        app.set_closing(false);
        assert!(app.start_op("submit").is_err(), "the end is final");

        // The window is gone without having said so.
        let app = test_app();
        drop(noting(&app, true));
        assert!(!app.ask(Ask::Focus));
        app.set_closing(true);
        assert!(app.try_end(), "an undelivered one holds nothing up");
    }

    #[test]
    fn wishes_before_the_window_are_kept() {
        for (asks, want) in [(vec![Ask::Quit], "quit"), (vec![Ask::Focus, Ask::Quit], "quit"), (vec![Ask::Quit, Ask::Focus], "focus")] {
            let app = test_app();
            assert!(asks.into_iter().all(|a| app.ask(a)));
            assert_eq!(noting(&app, true).try_iter().collect::<Vec<_>>(), [want]);
            assert_eq!(app.gate.lock().unwrap().focusing, u32::from(want == "focus"));
        }
        let app = test_app();
        assert!(!app.signal(true), "Ctrl-C while starting");
        assert_eq!(noting(&app, true).try_iter().collect::<Vec<_>>(), ["quit"]);
    }

    #[test]
    fn focus_is_refused_while_ending() {
        let app = test_app();
        let _got = noting(&app, true);
        let post = |app: &Arc<App>| {
            let r = Json(FocusReq { link: Some("ambar://join/abc".into()) });
            run_async(api_app_focus(State(app.clone()), r)).status()
        };
        assert_eq!(post(&app), StatusCode::OK);
        app.end();
        assert_eq!(post(&app), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[test]
    fn the_second_ctrl_c_does_not_wait() {
        run_async(async {
            let app = test_app();
            let op = app.start_op("submit").unwrap();
            let waiting = tokio::spawn({
                let app = app.clone();
                async move { until_quit(&app, false).await }
            });
            while app.shell.get().is_none() {
                tokio::task::yield_now().await;
            }
            assert!(!app.signal(true));
            assert!(app.start_op("sync").is_err(), "nothing new once quitting");
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            assert!(!waiting.is_finished(), "the submit goes on");
            assert!(!app.signal(false), "a terminate request is no impatience");
            assert!(!app.signal(true));
            waiting.await.unwrap();
            assert!(app.ended());
            assert!(app.signal(true), "the third one ends the program");
            drop(op);
        });
        // With a window it is the window that asks.
        let app = test_app();
        let got = noting(&app, true);
        app.set_closing(true);
        assert!(!app.signal(true) && !app.signal(true));
        assert_eq!(got.try_iter().count(), 2);
    }

    #[test]
    fn quitting_waits_exactly_as_long_as_needed() {
        run_async(async {
            let app = test_app();
            let op = app.start_op("submit").unwrap();
            app.ask(Ask::Quit);
            let end = app.clone();
            let waiting = tokio::spawn(async move { until_quit(&end, false).await });
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            assert!(!waiting.is_finished());
            drop(op);
            let start = std::time::Instant::now();
            waiting.await.unwrap();
            assert!(start.elapsed().as_millis() < 1000);
        });
    }

    #[test]
    fn no_server_starts_while_ending() {
        run_async(async {
            let app = test_app();
            // The end waits for whoever is starting one.
            let one = app.host_lock.lock().await;
            app.end();
            let end = app.clone();
            let ending = tokio::spawn(async move { end_hosting(&end).await });
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            assert!(!ending.is_finished());
            // Refused before anything is touched on disk.
            let nowhere = std::env::temp_dir().join(format!("ambar-never-{}", rand_hex(8)));
            let opts = HostOptions { data: Some(nowhere.clone()), ..Default::default() };
            assert_eq!(start_hosting(&app, opts).await.err().unwrap().message, "Ambar is closing.");
            assert!(!nowhere.exists() && !app.starting.load(Ordering::SeqCst));
            drop(one);
            ending.await.unwrap();
        });
    }

    #[test]
    fn plain_paths_for_explorer() {
        assert_eq!(plain_path(Path::new(r"\\?\C:\a,b\x.png")), PathBuf::from(r"C:\a,b\x.png"));
        assert_eq!(plain_path(Path::new(r"\\?\UNC\srv\share\x")), PathBuf::from(r"\\srv\share\x"));
        assert_eq!(plain_path(Path::new("/home/a/x")), PathBuf::from("/home/a/x"));
    }

    #[test]
    fn assets_are_embedded() {
        assert!(ASSETS.get_file("index.html").is_some());
    }
}
