//! HTTP API (DESIGN §6): routing, authentication, body limits and timeouts.

use crate::db::{self, AuthUser};
use crate::password::{self, DUMMY};
use crate::throttle::Attempt;
use crate::{Server, now, store};
use ambar_core::model::*;
use ambar_core::{AmbarError, Code, Result, chunk};
use axum::Json;
use axum::body::{Body, Bytes, HttpBody};
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Router, extract::DefaultBodyLimit};
use http_body::{Frame, SizeHint};
use rusqlite::Connection;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll as TaskPoll};
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

/// Most requests: a few small JSON values.
const SMALL: usize = 1 << 20;
/// `join` and `login`, the only bodies read from someone without a token.
const TINY: usize = 16 << 10;
/// Lists of paths or ids (≈ 200,000 ids).
const LIST: usize = 16 << 20;
/// A frame body plus headroom for the frame headers.
const CHUNKS: usize = chunk::MAX_BATCH + (1 << 20);
/// Submits and shelves: a first import of 50,000 files and 100,000 chunk references is ≈ 20 MiB.
const SUBMIT: usize = 256 << 20;

/// How fast a request body must arrive.
struct Pace {
    /// The first window: the whole body, or `rate * window` bytes, must arrive within it.
    grace: Duration,
    /// After the first window, each window must bring `rate * window` more bytes, or the end.
    window: Duration,
    rate: u64,
}

/// 32 KiB/s is a twentieth of a 5 Mbit/s home uplink: a 64 MiB batch may take 35 minutes. Measured
/// per window rather than on average, so fast bytes at the start buy no time to crawl later.
const PACE: Pace = Pace { grace: Duration::from_secs(60), window: Duration::from_secs(30), rate: 32 * 1024 };

/// A body read without a memory slot starts with at most this much buffer and grows as bytes
/// arrive: a large Content-Length alone costs nothing.
const UNRESERVED: usize = 64 << 10;

/// The memory slots big bodies and replies need.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Lists = 0,
    Chunks = 1,
    Submits = 2,
}

/// (for everybody, for one user) per kind. One user gets at most half, so one member (or a stolen
/// token) cannot hold every slot with slow requests; a client uses three transfer workers.
const SLOTS: [(usize, usize); 3] = [(16, 8), (8, 4), (2, 1)];

/// How many big bodies and replies may sit in memory at once, overall and per user.
pub struct Limits {
    global: [Arc<Semaphore>; 3],
    users: Mutex<HashMap<(i64, Kind), Arc<Semaphore>>>,
}

impl Default for Limits {
    fn default() -> Self {
        Self { global: SLOTS.map(|(all, _)| Arc::new(Semaphore::new(all))), users: Mutex::new(HashMap::new()) }
    }
}

/// A held memory slot; released on drop.
pub struct Slot {
    _user: OwnedSemaphorePermit,
    _global: OwnedSemaphorePermit,
}

impl Limits {
    async fn slot(&self, kind: Kind, user: i64) -> Result<Slot> {
        let mine = self
            .users
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry((user, kind))
            .or_insert_with(|| Arc::new(Semaphore::new(SLOTS[kind as usize].1)))
            .clone();
        // The user's own slot first: waiting for it holds nothing anybody else needs.
        let user = acquire(mine).await?;
        let global = acquire(self.global[kind as usize].clone()).await?;
        Ok(Slot { _user: user, _global: global })
    }
}

async fn acquire(sem: Arc<Semaphore>) -> Result<OwnedSemaphorePermit> {
    sem.acquire_owned().await.map_err(|_| AmbarError::internal("server is shutting down"))
}

pub fn router(server: Arc<Server>) -> Router {
    let p = "/v1/projects/{p}";
    Router::new()
        .route("/v1/info", get(info))
        .route("/v1/join", post(join))
        .route("/v1/login", post(login))
        .route("/v1/me", get(me))
        .route("/v1/password", post(set_password))
        .route("/v1/sessions", get(sessions))
        .route("/v1/sessions/{id}", delete(end_session))
        .route("/v1/projects", get(projects).post(create_project))
        .route(p, patch(update_project))
        .route(&format!("{p}/poll"), get(poll))
        .route(&format!("{p}/tree"), get(tree))
        .route(&format!("{p}/files"), post(files))
        .route(&format!("{p}/manifests"), post(manifests))
        .route(&format!("{p}/chunks/missing"), post(chunks_missing))
        .route(&format!("{p}/chunks"), post(chunks_put))
        .route(&format!("{p}/chunks/get"), post(chunks_get))
        .route(&format!("{p}/submit"), post(submit))
        .route(&format!("{p}/history"), get(history))
        .route(&format!("{p}/changes/{{n}}"), get(change))
        .route(&format!("{p}/locks"), get(locks))
        .route(&format!("{p}/lock"), post(lock))
        .route(&format!("{p}/unlock"), post(unlock))
        .route(&format!("{p}/shelves"), get(shelves).post(shelve))
        .route(&format!("{p}/shelves/{{id}}"), get(shelf).delete(shelf_delete))
        .route("/v1/users", get(users))
        .route("/v1/invites", post(invite))
        .route("/v1/users/{name}/revoke", post(revoke))
        .route("/v1/users/{name}/role", post(set_role))
        .fallback(|| async { ApiError(AmbarError::new(Code::NotFound, "Unknown API endpoint.")) })
        // Bodies are read by `read_body`, with its own limits and timeouts.
        .layer(DefaultBodyLimit::disable())
        .with_state(server)
}

// ───────────────────────────── plumbing ─────────────────────────────

pub struct ApiError(pub AmbarError);

impl From<AmbarError> for ApiError {
    fn from(e: AmbarError) -> Self {
        Self(e)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut e = self.0;
        if e.code == Code::Internal {
            // Internal details (database errors, host paths) stay in the server's log.
            tracing::error!("internal error: {}", e.message);
            e = AmbarError::internal("The server hit an internal error; its log has the details.");
        }
        let status = StatusCode::from_u16(e.code.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        (status, Json(ErrorBody { error: e })).into_response()
    }
}

type Reply<T> = std::result::Result<T, ApiError>;
type S = State<Arc<Server>>;

/// Runs blocking work (database, files, hashing) off the async threads.
async fn run<T: Send + 'static>(s: &Arc<Server>, f: impl FnOnce(&Server) -> Result<T> + Send + 'static) -> Result<T> {
    let s = s.clone();
    tokio::task::spawn_blocking(move || f(&s)).await.map_err(|e| AmbarError::internal(format!("worker failed: {e}")))?
}

fn unauthorized() -> AmbarError {
    AmbarError::new(Code::Unauthorized, "This computer is not signed in, or its session has ended.")
        .hint("Sign in again with `ambar login`.")
}

/// An authenticated request.
#[derive(Clone)]
struct Caller {
    user: AuthUser,
    token: [u8; 32],
    min: Role,
}

impl std::ops::Deref for Caller {
    type Target = AuthUser;
    fn deref(&self) -> &AuthUser {
        &self.user
    }
}

impl Caller {
    /// The token and role checked again, in the transaction that acts on them: the user may have
    /// been revoked while the request body was arriving.
    fn recheck(&self, c: &Connection) -> Result<AuthUser> {
        admit(db::auth(c, &self.token, now())?, self.min)
    }
}

fn admit(user: Option<AuthUser>, min: Role) -> Result<AuthUser> {
    let user = user.filter(|u| !u.disabled).ok_or_else(unauthorized)?;
    if user.role < min {
        return Err(AmbarError::new(
            Code::Forbidden,
            format!("This needs the {} role; {} is {}.", db::role_str(min), user.name, db::role_str(user.role)),
        ));
    }
    Ok(user)
}

/// Authenticates the request. Every token takes the same path: hash, then one indexed lookup.
async fn caller(s: &Arc<Server>, headers: &HeaderMap, min: Role, project: Option<i64>) -> Result<Caller> {
    let token =
        headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("").to_string();
    let hash = db::secret_hash(&token);
    let now = now();
    let user = run(s, move |s| {
        let user = s.db.read(|c| {
            let user = db::session(c, &hash)?;
            if let (Some(_), Some(p)) = (&user, project) {
                db::poll(c, p)?;
            }
            Ok(user)
        })?;
        if user.as_ref().is_some_and(|u| u.session.expires <= now) {
            s.db.write(|tx| db::drop_expired_sessions(tx, now))?;
            return Ok(None);
        }
        Ok(user)
    })
    .await?;
    let user = admit(user, min)?;
    let touch_user = user.last_seen.is_none_or(|t| now - t > 300) && s.seen.due(user.id, now, 300);
    let touch_session = now - user.session.last_seen >= db::TOUCH_SECS && s.seen_sessions.due(hash, now, db::TOUCH_SECS);
    if touch_user || touch_session {
        let s = s.clone();
        let id = user.id;
        tokio::task::spawn_blocking(move || {
            let r = s.db.write(|tx| {
                db::touch_session(tx, &hash, now)?;
                db::touch_user(tx, id, now)
            });
            if let Err(e) = r {
                tracing::warn!("could not record last_seen: {}", e.message);
            }
        });
    }
    Ok(Caller { user, token: hash, min })
}

fn project_id(p: std::result::Result<Path<String>, PathRejection>) -> Result<i64> {
    p.ok().and_then(|Path(p)| p.parse().ok()).ok_or_else(db::no_project)
}

fn too_large() -> AmbarError {
    AmbarError::invalid("The request is too large.").hint("Send it in smaller parts.")
}

/// Reads a whole body, refusing more than `limit` bytes and clients that stall or crawl.
async fn read_body(body: Body, limit: usize) -> Result<Vec<u8>> {
    read_paced(body, limit, &PACE).await
}

async fn read_paced(mut body: Body, limit: usize, pace: &Pace) -> Result<Vec<u8>> {
    let expected = body.size_hint().exact();
    if expected.is_some_and(|n| n > limit as u64) {
        return Err(too_large());
    }
    // Only bodies above SMALL are read under a memory slot; they may reserve what they announce.
    let reserve = if limit > SMALL { limit } else { UNRESERVED };
    let mut out = Vec::with_capacity(expected.unwrap_or(0).min(reserve as u64) as usize);
    let need = (pace.rate as f64 * pace.window.as_secs_f64()) as usize;
    let mut deadline = Instant::now() + pace.grace;
    let mut mark = 0;
    loop {
        let frame = tokio::time::timeout_at(deadline, std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)))
            .await
            .map_err(|_| AmbarError::invalid("The request arrived too slowly and was abandoned."))?;
        match frame {
            None => return Ok(out),
            Some(Err(_)) => return Err(AmbarError::invalid("The request body could not be read.")),
            Some(Ok(f)) => {
                if let Ok(data) = f.into_data() {
                    if out.len() + data.len() > limit {
                        return Err(too_large());
                    }
                    out.extend_from_slice(&data);
                    if out.len() - mark >= need {
                        mark = out.len();
                        deadline = Instant::now() + pace.window;
                    }
                }
            }
        }
    }
}

async fn read_json<T: DeserializeOwned>(body: Body, limit: usize) -> Result<T> {
    let bytes = read_body(body, limit).await?;
    serde_json::from_slice(&bytes).map_err(|e| AmbarError::invalid(format!("Malformed request: {e}")))
}

/// A small body that holds a password. What is wrong with it is not quoted: that could be the password.
async fn read_secret_json<T: DeserializeOwned>(body: Body) -> Result<T> {
    let bytes = read_body(body, TINY).await?;
    serde_json::from_slice(&bytes).map_err(|_| AmbarError::invalid("Malformed request."))
}

/// Runs password hashing off the async threads, a few at a time. The place in the queue is given back
/// when the work is done, also if nobody waits for it any more.
async fn hashing<T: Send + 'static>(s: &Arc<Server>, f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    let permit = acquire(s.hashing.clone()).await?;
    run(s, move |_| {
        let _permit = permit;
        f()
    })
    .await
}

/// A JSON list of up to `LIST` bytes; bodies above `SMALL` wait for a slot.
async fn read_list<T: DeserializeOwned>(s: &Server, user: i64, body: Body) -> Result<T> {
    if body.size_hint().exact().is_some_and(|n| n <= SMALL as u64) {
        return read_json(body, SMALL).await;
    }
    let _slot = s.limits.slot(Kind::Lists, user).await?;
    read_json(body, LIST).await
}

/// Bytes hyper takes from a [`Held`] reply at a time.
const PIECE: usize = 256 << 10;

/// A reply that keeps its memory slot until hyper has taken the last piece (or drops the reply),
/// so bytes waiting for a slow client stay counted. hyper takes the next piece only once its write
/// buffer has room.
struct Held {
    data: Bytes,
    _slot: Slot,
}

impl HttpBody for Held {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> TaskPoll<Option<std::result::Result<Frame<Bytes>, Self::Error>>> {
        if self.data.is_empty() {
            return TaskPoll::Ready(None);
        }
        let n = self.data.len().min(PIECE);
        TaskPoll::Ready(Some(Ok(Frame::data(self.data.split_to(n)))))
    }
    fn is_end_stream(&self) -> bool {
        self.data.is_empty()
    }
    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.data.len() as u64)
    }
}

fn held(slot: Slot, data: Vec<u8>, content_type: &'static str) -> Response {
    ([(header::CONTENT_TYPE, content_type)], Body::new(Held { data: data.into(), _slot: slot })).into_response()
}

fn query<T>(q: std::result::Result<Query<T>, QueryRejection>) -> Result<T> {
    q.map(|Query(q)| q).map_err(|e| AmbarError::invalid(format!("Malformed query: {}", e.body_text())))
}

fn ok() -> Json<serde_json::Value> {
    Json(serde_json::json!({}))
}

// ───────────────────────────── server and users ─────────────────────────────

async fn info(State(s): S) -> Json<ServerInfo> {
    Json(s.info())
}

/// IPv6 clients usually own a whole /64; count failures per network, not per address.
pub(crate) fn rate_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => {
                let mut seg = v6.segments();
                seg[4..].fill(0);
                IpAddr::V6(seg.into())
            }
        },
        v4 => v4,
    }
}

fn check_protocol(theirs: u32) -> Result<()> {
    if theirs == PROTOCOL_VERSION {
        return Ok(());
    }
    Err(AmbarError::new(Code::IncompatibleVersion, format!("This server speaks protocol {PROTOCOL_VERSION}; your Ambar speaks {theirs}."))
        .hint("Install the same Ambar version as the server."))
}

/// Takes an attempt back unless its result was a wrong guess.
fn settle<T>(s: &Server, attempt: &Attempt, r: Result<T>) -> Result<T> {
    match &r {
        Ok(_) => s.throttle.succeeded(attempt, Instant::now().into_std()),
        Err(e) if matches!(e.code, Code::Unauthorized | Code::BadLogin) => {}
        Err(_) => s.throttle.take_back(attempt),
    }
    r
}

/// Counts a guess at the password of `name`, waiting if that account is being slowed down.
async fn guess(s: &Server, attempt: &mut Attempt, name: &str) -> Result<()> {
    let wait = s.throttle.account(attempt, name, Instant::now().into_std())?;
    if !wait.is_zero() {
        tokio::time::sleep(wait).await;
    }
    Ok(())
}

async fn join(State(s): S, ConnectInfo(addr): ConnectInfo<SocketAddr>, body: Body) -> Reply<Json<JoinReply>> {
    let ip = rate_key(addr.ip());
    s.throttle.check(ip, Instant::now().into_std())?;
    let req: JoinRequest = read_secret_json(body).await?;
    check_protocol(req.protocol)?;
    let mut attempt = s.throttle.begin(ip, Instant::now().into_std())?;
    let r = try_join(&s, &mut attempt, req).await;
    let (token, user) = settle(&s, &attempt, r)?;
    Ok(Json(JoinReply { token, user, server: s.info() }))
}

async fn try_join(s: &Arc<Server>, attempt: &mut Attempt, req: JoinRequest) -> Result<(String, UserInfo)> {
    let (req, joining) = run(s, move |s| {
        let j = s.db.read(|c| db::joining(c, &req, now()))?;
        Ok((req, j))
    })
    .await?;
    let must_match = joining.must_match().map(str::to_owned);
    let Some(password) = req.password.clone().filter(|p| !p.0.is_empty()) else {
        return Err(match must_match {
            Some(_) => {
                AmbarError::new(Code::PasswordRequired, format!("{} has an account here already: its password is needed.", joining.name))
                    .hint("Forgotten? Ask an admin of the server for a reset link.")
            }
            None => AmbarError::new(Code::PasswordRequired, format!("Choose a password for {}.", joining.name))
                .hint("At least 8 characters. If Ambar does not ask for one, install the current version."),
        });
    };
    let proof = match must_match {
        Some(stored) => {
            guess(s, attempt, &joining.name).await?;
            hashing(
                s,
                move || {
                    if password::verify(&password, Some(&stored))? { Ok(db::Proof::Matched(stored)) } else { Err(db::bad_login()) }
                },
            )
            .await?
        }
        None => {
            password::check(&joining.name, &password)?;
            hashing(s, move || password::hash(&password).map(db::Proof::New)).await?
        }
    };
    run(s, move |s| s.db.write(|tx| db::join(tx, &req, &proof, now()))).await
}

async fn login(State(s): S, ConnectInfo(addr): ConnectInfo<SocketAddr>, body: Body) -> Reply<Json<JoinReply>> {
    let ip = rate_key(addr.ip());
    s.throttle.check(ip, Instant::now().into_std())?;
    let req: LoginRequest = read_secret_json(body).await?;
    check_protocol(req.protocol)?;
    let mut attempt = s.throttle.begin(ip, Instant::now().into_std())?;
    guess(&s, &mut attempt, &req.user).await?;
    let r = try_login(&s, req).await;
    let (token, user) = settle(&s, &attempt, r)?;
    Ok(Json(JoinReply { token, user, server: s.info() }))
}

/// Takes the same steps whether or not there is such an account, up to the answer.
async fn try_login(s: &Arc<Server>, req: LoginRequest) -> Result<(String, UserInfo)> {
    let LoginRequest { user, password, remember, device, .. } = req;
    let account = run(s, move |s| s.db.read(|c| db::account(c, &user))).await?.filter(|a| !a.disabled);
    let (id, stored) = account.and_then(|a| a.password.map(|p| (Some(a.id), p))).unwrap_or((None, DUMMY.to_owned()));
    let (stored, matches) = hashing(s, move || {
        let ok = password::verify(&password, Some(&stored))?;
        Ok((stored, ok))
    })
    .await?;
    match id {
        Some(id) if matches => run(s, move |s| s.db.write(|tx| db::login(tx, id, &stored, &device, remember, now()))).await,
        _ => Err(db::bad_login()),
    }
}

async fn set_password(State(s): S, ConnectInfo(addr): ConnectInfo<SocketAddr>, h: HeaderMap, body: Body) -> Reply<Json<serde_json::Value>> {
    let u = caller(&s, &h, Role::Viewer, None).await?;
    let req: PasswordRequest = read_secret_json(body).await?;
    password::check(&u.name, &req.new)?;
    let name = u.name.clone();
    let stored = run(&s, move |s| s.db.read(|c| db::account(c, &name))).await?.and_then(|a| a.password);
    let verified = match stored {
        None => None,
        Some(stored) => {
            let Some(current) = req.current.filter(|p| !p.0.is_empty()) else {
                return Err(AmbarError::new(Code::PasswordRequired, "Your current password is needed to change it.")
                    .hint("Forgotten? Ask an admin of the server for a reset link.")
                    .into());
            };
            // A stolen session must not be a way around the limits on guessing.
            let mut a = s.throttle.begin(rate_key(addr.ip()), Instant::now().into_std())?;
            guess(&s, &mut a, &u.name).await?;
            let r = hashing(&s, move || if password::verify(&current, Some(&stored))? { Ok(stored) } else { Err(db::bad_login()) }).await;
            Some(settle(&s, &a, r)?)
        }
    };
    let new = req.new;
    let hash = hashing(&s, move || password::hash(&new)).await?;
    run(&s, move |s| {
        s.db.write(|tx| {
            let id = u.recheck(tx)?.id;
            db::change_password(tx, id, &u.token, verified.as_deref(), &hash)
        })
    })
    .await?;
    Ok(ok())
}

#[derive(Deserialize)]
struct SessionsQuery {
    #[serde(default)]
    all: Option<String>,
}

async fn sessions(
    State(s): S,
    h: HeaderMap,
    q: std::result::Result<Query<SessionsQuery>, QueryRejection>,
) -> Reply<Json<Vec<SessionInfo>>> {
    let all = query(q)?.all.is_some_and(|v| matches!(v.as_str(), "1" | "true"));
    let u = caller(&s, &h, if all { Role::Admin } else { Role::Viewer }, None).await?;
    let user = (!all).then_some(u.id);
    Ok(Json(run(&s, move |s| s.db.read(|c| db::sessions(c, user, &u.token, now()))).await?))
}

async fn end_session(State(s): S, h: HeaderMap, id: std::result::Result<Path<String>, PathRejection>) -> Reply<Json<serde_json::Value>> {
    let u = caller(&s, &h, Role::Viewer, None).await?;
    let Ok(Path(id)) = id else { return Err(AmbarError::invalid("Malformed session id.").into()) };
    run(&s, move |s| s.db.write(|tx| db::end_session(tx, &u.recheck(tx)?, &u.token, &id))).await?;
    Ok(ok())
}

async fn set_role(State(s): S, h: HeaderMap, name: std::result::Result<Path<String>, PathRejection>, body: Body) -> Reply<Json<UserInfo>> {
    let u = caller(&s, &h, Role::Admin, None).await?;
    let Ok(Path(name)) = name else { return Err(AmbarError::invalid("Malformed user name.").into()) };
    let req: RoleRequest = read_json(body, SMALL).await?;
    Ok(Json(
        run(&s, move |s| {
            s.db.write(|tx| {
                u.recheck(tx)?;
                db::set_role(tx, &name, req.role)
            })
        })
        .await?,
    ))
}

async fn me(State(s): S, h: HeaderMap) -> Reply<Json<UserInfo>> {
    let u = caller(&s, &h, Role::Viewer, None).await?;
    Ok(Json(run(&s, move |s| s.db.read(|c| db::user_by_id(c, u.id))).await?))
}

/// For every role: who else is on the server is no secret among the people on it.
async fn users(State(s): S, h: HeaderMap) -> Reply<Json<Vec<UserInfo>>> {
    caller(&s, &h, Role::Viewer, None).await?;
    Ok(Json(run(&s, |s| s.users()).await?))
}

async fn invite(State(s): S, h: HeaderMap, body: Body) -> Reply<Json<InviteReply>> {
    let u = caller(&s, &h, Role::Admin, None).await?;
    let req: InviteRequest = read_json(body, SMALL).await?;
    // An invite without addresses is useless to the friend: refuse before a code is created.
    // (`Server::create_invite` stays usable for the host joining itself over loopback.)
    if s.advertised.read().unwrap_or_else(|e| e.into_inner()).0.is_empty() {
        return Err(AmbarError::new(
            Code::NoAddress,
            "Nobody could reach this server yet: it only listens on this computer.",
        )
        .hint("Connect Tailscale (picked up within 30 seconds), or allow the local network (`ambar host --lan`), or add an address with `ambar host --address <ip-or-name>`.")
        .into());
    }
    Ok(Json(run(&s, move |s| s.create_invite_checked(req, |c| u.recheck(c).map(drop))).await?))
}

async fn revoke(State(s): S, h: HeaderMap, name: std::result::Result<Path<String>, PathRejection>) -> Reply<Json<serde_json::Value>> {
    let u = caller(&s, &h, Role::Admin, None).await?;
    let Ok(Path(name)) = name else { return Err(AmbarError::invalid("Malformed user name.").into()) };
    run(&s, move |s| s.db.write(|tx| db::revoke(tx, u.recheck(tx)?.id, &name))).await?;
    Ok(ok())
}

// ───────────────────────────── projects ─────────────────────────────

async fn projects(State(s): S, h: HeaderMap) -> Reply<Json<Vec<ProjectInfo>>> {
    caller(&s, &h, Role::Viewer, None).await?;
    Ok(Json(run(&s, |s| s.db.read(db::projects)).await?))
}

async fn create_project(State(s): S, h: HeaderMap, body: Body) -> Reply<Json<ProjectInfo>> {
    let u = caller(&s, &h, Role::Member, None).await?;
    let req: CreateProject = read_json(body, SMALL).await?;
    Ok(Json(
        run(&s, move |s| {
            s.db.write(|tx| {
                u.recheck(tx)?;
                db::create_project(tx, &req, now())
            })
        })
        .await?,
    ))
}

async fn update_project(
    State(s): S,
    h: HeaderMap,
    p: std::result::Result<Path<String>, PathRejection>,
    body: Body,
) -> Reply<Json<ProjectInfo>> {
    let p = project_id(p)?;
    let u = caller(&s, &h, Role::Admin, Some(p)).await?;
    let req: UpdateProject = read_json(body, SMALL).await?;
    Ok(Json(
        run(&s, move |s| {
            s.db.write(|tx| {
                u.recheck(tx)?;
                db::update_project(tx, p, &req)
            })
        })
        .await?,
    ))
}

async fn poll(State(s): S, h: HeaderMap, p: std::result::Result<Path<String>, PathRejection>) -> Reply<Json<Poll>> {
    let p = project_id(p)?;
    caller(&s, &h, Role::Viewer, None).await?;
    Ok(Json(run(&s, move |s| s.db.read(|c| db::poll(c, p))).await?))
}

#[derive(Deserialize)]
struct TreeQuery {
    #[serde(default)]
    since: u64,
    #[serde(default)]
    at: Option<u64>,
}

async fn tree(
    State(s): S,
    h: HeaderMap,
    p: std::result::Result<Path<String>, PathRejection>,
    q: std::result::Result<Query<TreeQuery>, QueryRejection>,
) -> Reply<Json<Tree>> {
    let p = project_id(p)?;
    caller(&s, &h, Role::Viewer, None).await?;
    let q = query(q)?;
    Ok(Json(run(&s, move |s| s.db.read(|c| db::tree(c, p, q.since, q.at))).await?))
}

async fn files(State(s): S, h: HeaderMap, p: std::result::Result<Path<String>, PathRejection>, body: Body) -> Reply<Json<Vec<FileHead>>> {
    let p = project_id(p)?;
    let u = caller(&s, &h, Role::Viewer, Some(p)).await?;
    let req: FileQuery = read_list(&s, u.id, body).await?;
    Ok(Json(run(&s, move |s| s.db.read(|c| db::files(c, p, &req))).await?))
}

/// A reply may hold a million chunk references (≈ 85 MB): built and sent under a list slot.
async fn manifests(State(s): S, h: HeaderMap, p: std::result::Result<Path<String>, PathRejection>, body: Body) -> Reply<Response> {
    let p = project_id(p)?;
    let u = caller(&s, &h, Role::Viewer, Some(p)).await?;
    let slot = s.limits.slot(Kind::Lists, u.id).await?;
    let ids: Vec<String> = read_json(body, LIST).await?;
    let json = run(&s, move |s| {
        let ms = s.db.read(|c| db::manifests(c, &ids))?;
        serde_json::to_vec(&ms).map_err(AmbarError::internal)
    })
    .await?;
    Ok(held(slot, json, "application/json"))
}

async fn chunks_missing(
    State(s): S,
    h: HeaderMap,
    p: std::result::Result<Path<String>, PathRejection>,
    body: Body,
) -> Reply<Json<Vec<String>>> {
    let p = project_id(p)?;
    let u = caller(&s, &h, Role::Member, Some(p)).await?;
    let ids: Vec<String> = read_list(&s, u.id, body).await?;
    Ok(Json(run(&s, move |s| s.db.read(|c| db::missing_chunks(c, &ids))).await?))
}

async fn chunks_put(
    State(s): S,
    h: HeaderMap,
    p: std::result::Result<Path<String>, PathRejection>,
    body: Body,
) -> Reply<Json<serde_json::Value>> {
    let p = project_id(p)?;
    let u = caller(&s, &h, Role::Member, Some(p)).await?;
    let _slot = s.limits.slot(Kind::Chunks, u.id).await?;
    let body = read_body(body, CHUNKS).await?;
    run(&s, move |s| store::put_chunks(s.stores(), &s.inflight, &body, &|c| u.recheck(c).map(drop))).await?;
    Ok(ok())
}

async fn chunks_get(State(s): S, h: HeaderMap, p: std::result::Result<Path<String>, PathRejection>, body: Body) -> Reply<Response> {
    let p = project_id(p)?;
    let u = caller(&s, &h, Role::Viewer, Some(p)).await?;
    let ids: Vec<String> = read_list(&s, u.id, body).await?;
    let slot = s.limits.slot(Kind::Chunks, u.id).await?;
    let frames = run(&s, move |s| store::get_chunks(s.stores(), &ids)).await?;
    Ok(held(slot, frames, "application/octet-stream"))
}

fn check_submit_fields(workspace: &str, nonce: &str, message: &str, agent: Option<&str>) -> Result<()> {
    db::check_workspace(workspace)?;
    if nonce.is_empty() || nonce.len() > 128 {
        return Err(AmbarError::invalid("Missing or malformed nonce."));
    }
    if message.len() > 64 * 1024 || agent.is_some_and(|a| a.len() > 128) {
        return Err(AmbarError::invalid("The message or agent name is too long."));
    }
    Ok(())
}

async fn submit(State(s): S, h: HeaderMap, p: std::result::Result<Path<String>, PathRejection>, body: Body) -> Reply<Json<SubmitReply>> {
    let p = project_id(p)?;
    let u = caller(&s, &h, Role::Member, Some(p)).await?;
    let _slot = s.limits.slot(Kind::Submits, u.id).await?;
    let req: SubmitRequest = read_json(body, SUBMIT).await?;
    check_submit_fields(&req.workspace, &req.nonce, &req.message, req.agent.as_deref())?;
    let change = run(&s, move |s| {
        let SubmitRequest { workspace, message, files, agent, keep_locks, nonce } = req;
        let (files, problems) = db::prepare(files);
        let agent = agent.map(|a| db::label(&a, 64)).filter(|a| !a.is_empty());
        let ctx = db::SubmitCtx {
            project: p,
            user: u.id,
            workspace: &workspace,
            message: &message,
            agent: agent.as_deref(),
            keep_locks,
            nonce: &nonce,
        };
        let change = s.db.write(|tx| {
            u.recheck(tx)?;
            db::submit(tx, &ctx, &files, problems, now())
        })?;
        // Here and not after the await: a client that hangs up now has submitted all the same.
        s.submitted.notify_one();
        Ok(change)
    })
    .await?;
    Ok(Json(SubmitReply { change }))
}

#[derive(Deserialize)]
struct HistoryQuery {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    before: Option<u64>,
    #[serde(default)]
    limit: Option<u64>,
}

async fn history(
    State(s): S,
    h: HeaderMap,
    p: std::result::Result<Path<String>, PathRejection>,
    q: std::result::Result<Query<HistoryQuery>, QueryRejection>,
) -> Reply<Json<Vec<ChangeInfo>>> {
    let p = project_id(p)?;
    caller(&s, &h, Role::Viewer, None).await?;
    let q = query(q)?;
    Ok(Json(run(&s, move |s| s.db.read(|c| db::history(c, p, q.path.as_deref(), q.before, q.limit))).await?))
}

async fn change(State(s): S, h: HeaderMap, pn: std::result::Result<Path<(String, String)>, PathRejection>) -> Reply<Json<ChangeDetail>> {
    let Ok(Path((p, n))) = pn else { return Err(db::no_project().into()) };
    let p: i64 = p.parse().map_err(|_| db::no_project())?;
    let n: u64 = n.parse().map_err(|_| AmbarError::new(Code::NotFound, "No such change."))?;
    caller(&s, &h, Role::Viewer, None).await?;
    Ok(Json(run(&s, move |s| s.db.read(|c| db::change(c, p, n))).await?))
}

// ───────────────────────────── locks ─────────────────────────────

async fn locks(State(s): S, h: HeaderMap, p: std::result::Result<Path<String>, PathRejection>) -> Reply<Json<Vec<LockInfo>>> {
    let p = project_id(p)?;
    caller(&s, &h, Role::Viewer, None).await?;
    Ok(Json(run(&s, move |s| s.db.read(|c| db::locks(c, p))).await?))
}

async fn lock(State(s): S, h: HeaderMap, p: std::result::Result<Path<String>, PathRejection>, body: Body) -> Reply<Json<LockReply>> {
    let p = project_id(p)?;
    let u = caller(&s, &h, Role::Member, Some(p)).await?;
    let req: LockRequest = read_list(&s, u.id, body).await?;
    Ok(Json(run(&s, move |s| s.db.write(|tx| db::lock(tx, p, u.recheck(tx)?.id, &req, now()))).await?))
}

async fn unlock(State(s): S, h: HeaderMap, p: std::result::Result<Path<String>, PathRejection>, body: Body) -> Reply<Json<LockReply>> {
    let p = project_id(p)?;
    let u = caller(&s, &h, Role::Member, Some(p)).await?;
    let req: UnlockRequest = read_list(&s, u.id, body).await?;
    Ok(Json(run(&s, move |s| s.db.write(|tx| db::unlock(tx, p, &u.recheck(tx)?, &req))).await?))
}

// ───────────────────────────── shelves ─────────────────────────────

async fn shelves(State(s): S, h: HeaderMap, p: std::result::Result<Path<String>, PathRejection>) -> Reply<Json<Vec<ShelfInfo>>> {
    let p = project_id(p)?;
    caller(&s, &h, Role::Viewer, None).await?;
    Ok(Json(run(&s, move |s| s.db.read(|c| db::shelves(c, p))).await?))
}

async fn shelve(State(s): S, h: HeaderMap, p: std::result::Result<Path<String>, PathRejection>, body: Body) -> Reply<Json<ShelfInfo>> {
    let p = project_id(p)?;
    let u = caller(&s, &h, Role::Member, Some(p)).await?;
    let _slot = s.limits.slot(Kind::Submits, u.id).await?;
    let req: ShelveRequest = read_json(body, SUBMIT).await?;
    if req.message.len() > 64 * 1024 {
        return Err(AmbarError::invalid("The message is too long.").into());
    }
    Ok(Json(run(&s, move |s| s.db.write(|tx| db::shelve(tx, p, u.recheck(tx)?.id, &req, now()))).await?))
}

fn shelf_ids(pid: std::result::Result<Path<(String, String)>, PathRejection>) -> Result<(i64, i64)> {
    let Ok(Path((p, id))) = pid else { return Err(db::no_project()) };
    let p = p.parse().map_err(|_| db::no_project())?;
    let id = id.parse().map_err(|_| AmbarError::new(Code::NotFound, "No such shelf."))?;
    Ok((p, id))
}

async fn shelf(State(s): S, h: HeaderMap, pid: std::result::Result<Path<(String, String)>, PathRejection>) -> Reply<Json<ShelfDetail>> {
    let (p, id) = shelf_ids(pid)?;
    caller(&s, &h, Role::Viewer, None).await?;
    Ok(Json(run(&s, move |s| s.db.read(|c| db::shelf(c, p, id))).await?))
}

async fn shelf_delete(
    State(s): S,
    h: HeaderMap,
    pid: std::result::Result<Path<(String, String)>, PathRejection>,
) -> Reply<Json<serde_json::Value>> {
    let (p, id) = shelf_ids(pid)?;
    let u = caller(&s, &h, Role::Member, Some(p)).await?;
    run(&s, move |s| s.db.write(|tx| db::delete_shelf(tx, p, &u.recheck(tx)?, id))).await?;
    Ok(ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `first` bytes at once, then `then` bytes every `every`, `times` times.
    struct Drip {
        first: usize,
        then: usize,
        every: Duration,
        times: usize,
        hint: Option<u64>,
        sleep: Option<Pin<Box<tokio::time::Sleep>>>,
    }

    impl HttpBody for Drip {
        type Data = Bytes;
        type Error = std::convert::Infallible;

        fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> TaskPoll<Option<std::result::Result<Frame<Bytes>, Self::Error>>> {
            if self.first > 0 {
                let n = std::mem::take(&mut self.first);
                return TaskPoll::Ready(Some(Ok(Frame::data(vec![0u8; n].into()))));
            }
            if self.times == 0 {
                return TaskPoll::Ready(None);
            }
            let every = self.every;
            let sleep = self.sleep.get_or_insert_with(|| Box::pin(tokio::time::sleep(every)));
            if sleep.as_mut().poll(cx).is_pending() {
                return TaskPoll::Pending;
            }
            self.sleep = None;
            self.times -= 1;
            TaskPoll::Ready(Some(Ok(Frame::data(vec![0u8; self.then].into()))))
        }
        fn size_hint(&self) -> SizeHint {
            self.hint.map_or_else(SizeHint::default, SizeHint::with_exact)
        }
    }

    /// At most four at once, also when nobody waits for the answer any more.
    #[tokio::test(flavor = "multi_thread")]
    async fn hashing_is_limited_even_for_requests_that_hung_up() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("d");
        Server::init(&data, "S").unwrap();
        let s = Server::open(&data).unwrap();
        let (running, most, done) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let gate = Arc::new(std::sync::RwLock::new(()));
        let start = || {
            let (s, running, most, done, gate) = (s.clone(), running.clone(), most.clone(), done.clone(), gate.clone());
            tokio::spawn(async move {
                hashing(&s, move || {
                    most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    drop(gate.read());
                    running.fetch_sub(1, Ordering::SeqCst);
                    done.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
                .await
            })
        };
        let closed = gate.write().unwrap();
        let gone: Vec<_> = (0..4).map(|_| start()).collect();
        while running.load(Ordering::SeqCst) < 4 {
            std::thread::sleep(Duration::from_millis(5));
        }
        gone.iter().for_each(|t| t.abort());
        let rest: Vec<_> = (0..8).map(|_| start()).collect();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!((running.load(Ordering::SeqCst), done.load(Ordering::SeqCst)), (4, 0), "hung up, but still working");
        drop(closed);
        for t in rest {
            t.await.unwrap().unwrap();
        }
        assert_eq!((most.load(Ordering::SeqCst), done.load(Ordering::SeqCst)), (4, 12));
    }

    const FAST: Pace = Pace { grace: Duration::from_millis(300), window: Duration::from_millis(200), rate: 1000 };

    fn drip(first: usize, then: usize, every_ms: u64, times: usize) -> Body {
        Body::new(Drip { first, then, every: Duration::from_millis(every_ms), times, hint: None, sleep: None })
    }

    #[tokio::test]
    async fn a_steady_body_may_take_longer_than_the_grace_period() {
        let started = std::time::Instant::now();
        // 5000 B/s nominal; still twice the minimum if Windows' timer stretches each sleep to 47 ms.
        let out = read_paced(drip(0, 100, 20, 40), SUBMIT, &FAST).await.unwrap();
        assert_eq!(out.len(), 4000);
        assert!(started.elapsed() > FAST.grace);
    }

    #[tokio::test]
    async fn early_bytes_buy_no_time_to_crawl_later() {
        // 1000 bytes at once would cover several seconds at the minimum average rate.
        let started = std::time::Instant::now();
        let e = read_paced(drip(1000, 1, 20, 200), SUBMIT, &FAST).await.unwrap_err();
        assert!(e.message.contains("too slowly"), "{}", e.message);
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
    }

    #[tokio::test]
    async fn a_trickle_is_cut_off_after_the_grace_period() {
        let started = std::time::Instant::now();
        assert!(read_paced(drip(0, 1, 50, 1000), SUBMIT, &FAST).await.is_err());
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
    }

    #[tokio::test]
    async fn an_announced_length_reserves_memory_only_under_a_slot() {
        let body = |n: u64| Body::new(Drip { first: 0, then: 0, every: Duration::ZERO, times: 0, hint: Some(n), sleep: None });
        let small = read_paced(body(SMALL as u64), SMALL, &FAST).await.unwrap();
        assert!(small.capacity() <= UNRESERVED, "{}", small.capacity());
        let big = read_paced(body(LIST as u64), LIST, &FAST).await.unwrap();
        assert!(big.capacity() >= LIST);
    }
}
