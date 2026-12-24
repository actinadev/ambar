//! HTTPS to one server. The server's certificate is pinned: exactly the SHA-256 from the invite is
//! accepted, nothing else (no CA, no host name). No proxies, no redirects.

use crate::Home;
use ambar_core::model::*;
use reqwest::Method;
use reqwest::blocking::Client;
use rustls::DigitallySignedStruct;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::Digest;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const CONNECT: Duration = Duration::from_millis(2500);
/// Longest wait for the answer to a small request, and for each read of any answer: the reply body
/// is read piece by piece, so a large download over a slow link only fails if it stalls. Uploads
/// and submits have no such limit (they may legitimately take long); TCP keepalive ends them if
/// the peer disappears.
const STALL: Duration = Duration::from_secs(120);
const ATTEMPTS: u32 = 4;

#[derive(Debug)]
struct Pinned {
    fingerprint: [u8; 32],
    provider: Arc<CryptoProvider>,
    mismatch: Arc<AtomicBool>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if sha2::Sha256::digest(end_entity.as_ref()).as_slice() == self.fingerprint {
            Ok(ServerCertVerified::assertion())
        } else {
            self.mismatch.store(true, Ordering::SeqCst);
            Err(rustls::Error::InvalidCertificate(rustls::CertificateError::ApplicationVerificationFailure))
        }
    }

    // The handshake signature is still verified: it proves the peer holds the pinned certificate's key.
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

pub(crate) fn parse_fingerprint(f: &str) -> Result<[u8; 32]> {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(f.trim())
        .ok()
        .and_then(|v| <[u8; 32]>::try_from(v).ok())
        .ok_or_else(|| AmbarError::invalid("The server fingerprint in the invite is malformed.").hint("Ask for a new invite."))
}

/// A connection to one server. Cheap to clone; usable from several threads.
#[derive(Clone)]
pub struct Remote {
    inner: Arc<Inner>,
}

/// What requests are signed with.
pub(crate) enum Auth {
    /// Nothing yet: joining and signing in.
    None,
    Token(String),
    /// This computer has no usable session; every request that needs one fails with this.
    SignedOut(AmbarError),
}

/// Answered without a session.
const OPEN: &[&str] = &["/v1/info", "/v1/join", "/v1/login"];

struct Inner {
    http: Client,
    addresses: Vec<String>,
    port: u16,
    auth: Auth,
    name: String,
    server_id: String,
    /// The address that answered last.
    best: Mutex<Option<String>>,
    mismatch: Arc<AtomicBool>,
    home: Option<Home>,
}

impl Remote {
    pub(crate) fn connect(
        addresses: Vec<String>,
        port: u16,
        fingerprint: &str,
        auth: Auth,
        name: &str,
        server_id: &str,
        last: Option<String>,
        home: Option<Home>,
    ) -> Result<Remote> {
        if addresses.is_empty() {
            return Err(AmbarError::invalid(format!("No address is known for server {name}."))
                .hint("Ask for a new invite and run `ambar join <link>`."));
        }
        // The ring provider is the one this project builds with; its post-quantum gap is irrelevant to pinning.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mismatch = Arc::new(AtomicBool::new(false));
        let verifier = Pinned { fingerprint: parse_fingerprint(fingerprint)?, provider: provider.clone(), mismatch: mismatch.clone() };
        let mut tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(AmbarError::internal)?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_no_client_auth();
        tls.alpn_protocols = vec![b"http/1.1".to_vec()];
        // No client-wide timeout: requests set their own (see `send`). Keepalive notices a dead peer
        // even while a long upload waits for its answer.
        let http = reqwest::blocking::Client::builder()
            .timeout(None)
            .connect_timeout(CONNECT)
            .tls_backend_preconfigured(tls)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .http1_only()
            .tcp_keepalive(Duration::from_secs(20))
            .tcp_keepalive_interval(Duration::from_secs(10))
            .tcp_keepalive_retries(4u32)
            .pool_idle_timeout(Duration::from_secs(50))
            .user_agent(concat!("ambar/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(AmbarError::internal)?;
        Ok(Remote {
            inner: Arc::new(Inner {
                http,
                addresses,
                port,
                auth,
                name: name.to_string(),
                server_id: server_id.to_string(),
                best: Mutex::new(last),
                mismatch,
                home,
            }),
        })
    }

    pub fn server_id(&self) -> &str {
        &self.inner.server_id
    }
    pub fn name(&self) -> &str {
        &self.inner.name
    }

    /// The address that answered last.
    pub(crate) fn address(&self) -> Option<String> {
        self.inner.best.lock().unwrap().clone()
    }

    fn offline(&self) -> AmbarError {
        let i = &self.inner;
        AmbarError::new(Code::Offline, format!("Cannot reach the server {} at {} (port {}).", i.name, i.addresses.join(", "), i.port)).hint(
            "Check that the host PC is on and running `ambar host`, and that this computer is connected to the same \
             Tailscale network (`tailscale status`). Then run `ambar doctor`. Work that needs no server still works.",
        )
    }

    fn identity(&self, addr: &str) -> AmbarError {
        AmbarError::new(
            Code::ServerIdentity,
            format!("The server at {addr} is not {}: its certificate does not match the one in your invite.", self.inner.name),
        )
        .hint(match &self.inner.home {
            // Known here, and its certificate with it.
            Some(_) => format!(
                "Someone may be intercepting the connection: do not continue. Only if its admin confirms that the server was \
                 set up again, run `ambar logout --forget --server {:?}`, ask for a new invite and run `ambar join <link>`.",
                self.inner.name
            ),
            None => "Someone may be intercepting the connection: do not continue. Ask the server's admin for a new link.".into(),
        })
    }

    /// Finds an address that accepts TCP connections, trying the remembered one first and racing the rest.
    fn pick(&self) -> Result<String> {
        let i = &self.inner;
        let best = i.best.lock().unwrap().clone();
        let (tx, rx) = mpsc::channel::<String>();
        let mut order: Vec<String> = best.iter().cloned().collect();
        order.extend(i.addresses.iter().filter(|a| Some(*a) != best.as_ref()).cloned());
        let port = i.port;
        for (n, addr) in order.into_iter().enumerate() {
            let tx = tx.clone();
            std::thread::spawn(move || {
                if n > 0 {
                    // The remembered address gets a head start.
                    std::thread::sleep(Duration::from_millis(150));
                }
                let host = addr.trim_start_matches('[').trim_end_matches(']').to_string();
                let Ok(sockets) = (host.as_str(), port).to_socket_addrs() else { return };
                for s in sockets {
                    if TcpStream::connect_timeout(&s, CONNECT).is_ok() {
                        let _ = tx.send(addr);
                        return;
                    }
                }
            });
        }
        drop(tx);
        let deadline = Instant::now() + CONNECT + Duration::from_millis(800);
        let got = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).map_err(|_| self.offline())?;
        self.remember(&got);
        Ok(got)
    }

    fn remember(&self, addr: &str) {
        let mut best = self.inner.best.lock().unwrap();
        if best.as_deref() == Some(addr) {
            return;
        }
        *best = Some(addr.to_string());
        if let Some(home) = &self.inner.home {
            crate::config::remember_address(home, &self.inner.server_id, addr);
        }
    }

    fn url(&self, addr: &str, path: &str) -> String {
        let host = if addr.contains(':') && !addr.starts_with('[') { format!("[{addr}]") } else { addr.to_string() };
        format!("https://{host}:{}{path}", self.inner.port)
    }

    /// Sends a request, failing over between addresses and retrying idempotent requests on transient errors.
    fn send(&self, method: Method, path: &str, body: Option<(&'static str, Vec<u8>)>, idempotent: bool) -> Result<Vec<u8>> {
        self.send_with(method, path, body, idempotent, Some(STALL))
    }

    fn send_with(
        &self,
        method: Method,
        path: &str,
        body: Option<(&'static str, Vec<u8>)>,
        idempotent: bool,
        timeout: Option<Duration>,
    ) -> Result<Vec<u8>> {
        let token = match &self.inner.auth {
            _ if OPEN.contains(&path) => None,
            Auth::None => None,
            Auth::Token(t) => Some(t),
            Auth::SignedOut(e) => return Err(e.clone()),
        };
        let mut addr = self.pick()?;
        let mut repicked = false;
        let mut attempt = 0;
        loop {
            attempt += 1;
            let mut req = self.inner.http.request(method.clone(), self.url(&addr, path));
            if let Some(t) = token {
                req = req.bearer_auth(t);
            }
            if let Some((ctype, b)) = &body {
                req = req.header(reqwest::header::CONTENT_TYPE, *ctype).body(b.clone());
            }
            if let Some(t) = timeout {
                req = req.timeout(t);
            }
            let transient = match req.send() {
                Ok(mut resp) => {
                    let status = resp.status();
                    let mut bytes = Vec::with_capacity(resp.content_length().unwrap_or(0).min(1 << 27) as usize);
                    match std::io::Read::read_to_end(&mut resp, &mut bytes) {
                        Ok(_) if status.is_success() => return Ok(bytes),
                        Ok(_) if matches!(status.as_u16(), 502..=504) && idempotent => {
                            format!("server answered {status}: {}", String::from_utf8_lossy(&bytes))
                        }
                        Ok(_) => return Err(self.http_error(status.as_u16(), &bytes)),
                        Err(e) => e.to_string(),
                    }
                }
                Err(e) => {
                    if self.inner.mismatch.swap(false, Ordering::SeqCst) {
                        return Err(self.identity(&addr));
                    }
                    if e.is_connect() && !repicked {
                        // The address that worked stopped working: look again.
                        repicked = true;
                        self.inner.best.lock().unwrap().take();
                        addr = self.pick()?;
                        attempt -= 1;
                        continue;
                    }
                    if e.is_connect() {
                        return Err(self.offline());
                    }
                    error_chain(&e)
                }
            };
            if !idempotent || attempt >= ATTEMPTS {
                return Err(AmbarError::new(Code::Offline, format!("The connection to {} failed: {transient}", self.inner.name))
                    .hint("Run the command again; if it keeps failing, run `ambar doctor`."));
            }
            tracing::debug!("retrying {path} after: {transient}");
            std::thread::sleep(Duration::from_millis(400 << attempt));
        }
    }

    fn http_error(&self, status: u16, body: &[u8]) -> AmbarError {
        let mut e = match serde_json::from_slice::<ErrorBody>(body) {
            Ok(b) => b.error,
            Err(_) => AmbarError::new(
                match status {
                    400 => Code::Invalid,
                    401 => Code::Unauthorized,
                    403 => Code::Forbidden,
                    404 => Code::NotFound,
                    426 => Code::IncompatibleVersion,
                    429 => Code::RateLimited,
                    _ => Code::Internal,
                },
                format!("The server answered {status}: {}", String::from_utf8_lossy(&body[..body.len().min(300)])),
            ),
        };
        if e.hint.is_none() {
            e.hint = match e.code {
                Code::Unauthorized => {
                    Some(format!("Your sign-in to {} is not valid any more. Sign in again with `ambar login`.", self.inner.name))
                }
                Code::Forbidden => Some("Ask an admin of the server to give you the right role.".into()),
                Code::IncompatibleVersion => Some("Update Ambar on this computer or on the host to the same version.".into()),
                _ => None,
            };
        }
        e
    }

    pub(crate) fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        decode(&self.send(Method::GET, path, None, true)?)
    }

    pub(crate) fn post<B: Serialize + ?Sized, T: DeserializeOwned>(&self, path: &str, body: &B, idempotent: bool) -> Result<T> {
        let b = serde_json::to_vec(body).map_err(AmbarError::internal)?;
        decode(&self.send(Method::POST, path, Some(("application/json", b)), idempotent)?)
    }

    fn method<B: Serialize + ?Sized, T: DeserializeOwned>(&self, m: Method, path: &str, body: &B) -> Result<T> {
        let b = serde_json::to_vec(body).map_err(AmbarError::internal)?;
        decode(&self.send(m, path, Some(("application/json", b)), true)?)
    }

    pub(crate) fn post_raw(&self, path: &str, ctype: &'static str, body: Vec<u8>) -> Result<Vec<u8>> {
        self.send(Method::POST, path, Some((ctype, body)), true)
    }

    // ─────────────── account level ───────────────

    pub fn info(&self) -> Result<ServerInfo> {
        self.get("/v1/info")
    }
    pub fn me(&self) -> Result<UserInfo> {
        self.get("/v1/me")
    }
    pub fn projects(&self) -> Result<Vec<ProjectInfo>> {
        self.get("/v1/projects")
    }
    /// Finds a project by name (case-insensitive) or numeric id.
    pub fn project(&self, name_or_id: &str) -> Result<ProjectInfo> {
        let all = self.projects()?;
        let wanted = name_or_id.trim();
        let found = all.iter().find(|p| p.name == wanted).or_else(|| all.iter().find(|p| p.name.eq_ignore_ascii_case(wanted)));
        let found = found.or_else(|| wanted.parse::<i64>().ok().and_then(|id| all.iter().find(|p| p.id == id)));
        found.cloned().ok_or_else(|| {
            let names: Vec<&str> = all.iter().map(|p| p.name.as_str()).collect();
            AmbarError::new(Code::NotFound, format!("The server {} has no project {wanted:?}.", self.inner.name)).hint(
                if names.is_empty() {
                    "Create one with `ambar create` in the project folder.".to_string()
                } else {
                    format!("Projects: {}. Run `ambar clone <project> <folder>`.", names.join(", "))
                },
            )
        })
    }
    pub fn create_project(&self, req: &CreateProject) -> Result<ProjectInfo> {
        self.post("/v1/projects", req, false)
    }
    pub fn update_project(&self, project: i64, req: &UpdateProject) -> Result<ProjectInfo> {
        self.method(Method::PATCH, &format!("/v1/projects/{project}"), req)
    }
    pub fn users(&self) -> Result<Vec<UserInfo>> {
        self.get("/v1/users")
    }
    pub fn invite(&self, req: &InviteRequest) -> Result<InviteReply> {
        self.post("/v1/invites", req, false)
    }
    pub fn revoke(&self, name: &str) -> Result<()> {
        let _: serde_json::Value = self.post(&format!("/v1/users/{}/revoke", enc(name)), &serde_json::json!({}), true)?;
        Ok(())
    }
    pub fn set_role(&self, name: &str, role: Role) -> Result<UserInfo> {
        self.post(&format!("/v1/users/{}/role", enc(name)), &RoleRequest { role }, true)
    }
    /// The computers signed in to this account, or to every account (admins).
    pub fn sessions(&self, all: bool) -> Result<Vec<SessionInfo>> {
        self.get(if all { "/v1/sessions?all=1" } else { "/v1/sessions" })
    }
    /// Signs a computer out by its session's id; `current` is this one.
    pub fn end_session(&self, id: &str) -> Result<()> {
        // Not repeated by itself: the second try would report that there is no such session.
        let _: serde_json::Value = decode(&self.send(Method::DELETE, &format!("/v1/sessions/{}", enc(id)), None, false)?)?;
        Ok(())
    }
    /// `current` may be left out while the account has no password. Ends the account's other sessions.
    pub fn set_password(&self, current: Option<&Secret>, new: &Secret) -> Result<()> {
        let req = PasswordRequest { current: current.cloned(), new: new.clone() };
        let _: serde_json::Value = self.post("/v1/password", &req, false).map_err(|e| self.before_accounts(e))?;
        Ok(())
    }
    pub(crate) fn join(&self, req: &JoinRequest) -> Result<JoinReply> {
        self.post("/v1/join", req, false)
    }
    pub(crate) fn login(&self, req: &LoginRequest) -> Result<JoinReply> {
        self.post("/v1/login", req, false).map_err(|e| self.before_accounts(e))
    }

    /// Servers from before accounts do not know these requests.
    fn before_accounts(&self, e: AmbarError) -> AmbarError {
        if e.code != Code::NotFound {
            return e;
        }
        AmbarError::new(Code::IncompatibleVersion, format!("{} runs an older version of Ambar, without passwords.", self.inner.name))
            .hint("Update Ambar on the host computer. Until then, computers are added with an invite: `ambar join <link>`.")
    }

    // ─────────────── project level ───────────────

    pub(crate) fn poll(&self, p: i64) -> Result<Poll> {
        self.get(&format!("/v1/projects/{p}/poll"))
    }
    pub(crate) fn tree(&self, p: i64, since: u64, at: Option<u64>) -> Result<Tree> {
        let at = at.map(|a| format!("&at={a}")).unwrap_or_default();
        let t: Tree = self.get(&format!("/v1/projects/{p}/tree?since={since}{at}"))?;
        Ok(t)
    }
    pub(crate) fn files(&self, p: i64, paths: Vec<String>, at: Option<u64>) -> Result<Vec<FileHead>> {
        let mut out = Vec::with_capacity(paths.len());
        for part in paths.chunks(2000) {
            let heads: Vec<FileHead> = self.post(&format!("/v1/projects/{p}/files"), &FileQuery { paths: part.to_vec(), at }, true)?;
            out.extend(heads);
        }
        Ok(out)
    }
    pub(crate) fn manifests(&self, p: i64, ids: &[String]) -> Result<Vec<Manifest>> {
        let mut out = Vec::with_capacity(ids.len());
        for part in ids.chunks(500) {
            let ms: Vec<Manifest> = self.post(&format!("/v1/projects/{p}/manifests"), part, true)?;
            out.extend(ms);
        }
        Ok(out)
    }
    pub(crate) fn missing(&self, p: i64, ids: &[String]) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for part in ids.chunks(4096) {
            let m: Vec<String> = self.post(&format!("/v1/projects/{p}/chunks/missing"), part, true)?;
            out.extend(m);
        }
        Ok(out)
    }
    pub(crate) fn put_chunks(&self, p: i64, frames: Vec<u8>) -> Result<()> {
        self.send_with(Method::POST, &format!("/v1/projects/{p}/chunks"), Some(("application/octet-stream", frames)), true, None)?;
        Ok(())
    }
    pub(crate) fn get_chunks(&self, p: i64, ids: &[String]) -> Result<Vec<u8>> {
        let b = serde_json::to_vec(ids).map_err(AmbarError::internal)?;
        self.post_raw(&format!("/v1/projects/{p}/chunks/get"), "application/json", b)
    }
    /// Idempotent thanks to the request's nonce.
    pub(crate) fn submit(&self, p: i64, req: &SubmitRequest) -> Result<SubmitReply> {
        let b = serde_json::to_vec(req).map_err(AmbarError::internal)?;
        decode(&self.send_with(Method::POST, &format!("/v1/projects/{p}/submit"), Some(("application/json", b)), true, None)?)
    }
    pub(crate) fn history(&self, p: i64, path: Option<&str>, before: Option<u64>, limit: Option<u32>) -> Result<Vec<ChangeInfo>> {
        let mut q = Vec::new();
        if let Some(path) = path {
            q.push(format!("path={}", enc(path)));
        }
        if let Some(b) = before {
            q.push(format!("before={b}"));
        }
        if let Some(l) = limit {
            q.push(format!("limit={l}"));
        }
        self.get(&format!("/v1/projects/{p}/history?{}", q.join("&")))
    }
    pub(crate) fn change(&self, p: i64, n: u64) -> Result<ChangeDetail> {
        self.get(&format!("/v1/projects/{p}/changes/{n}"))
    }
    pub(crate) fn locks(&self, p: i64) -> Result<Vec<LockInfo>> {
        self.get(&format!("/v1/projects/{p}/locks"))
    }
    pub(crate) fn lock(&self, p: i64, req: &LockRequest) -> Result<LockReply> {
        self.post(&format!("/v1/projects/{p}/lock"), req, true)
    }
    pub(crate) fn unlock(&self, p: i64, req: &UnlockRequest) -> Result<LockReply> {
        self.post(&format!("/v1/projects/{p}/unlock"), req, true)
    }
    pub(crate) fn shelves(&self, p: i64) -> Result<Vec<ShelfInfo>> {
        self.get(&format!("/v1/projects/{p}/shelves"))
    }
    pub(crate) fn shelve(&self, p: i64, req: &ShelveRequest) -> Result<ShelfInfo> {
        self.post(&format!("/v1/projects/{p}/shelves"), req, false)
    }
    pub(crate) fn shelf(&self, p: i64, id: i64) -> Result<ShelfDetail> {
        self.get(&format!("/v1/projects/{p}/shelves/{id}"))
    }
    pub(crate) fn shelf_delete(&self, p: i64, id: i64) -> Result<()> {
        self.send(Method::DELETE, &format!("/v1/projects/{p}/shelves/{id}"), None, true)?;
        Ok(())
    }
}

fn decode<T: DeserializeOwned>(b: &[u8]) -> Result<T> {
    let b = if b.is_empty() { b"null".as_slice() } else { b };
    serde_json::from_slice(b).map_err(|e| {
        AmbarError::new(Code::IncompatibleVersion, format!("Unexpected answer from the server: {e}"))
            .hint("Make sure this computer and the host run the same version of Ambar.")
    })
}

fn error_chain(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut src = e.source();
    while let Some(x) = src {
        s.push_str(": ");
        s.push_str(&x.to_string());
        src = x.source();
    }
    s
}

/// Percent-encodes a query or path value.
fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn encodes_queries() {
        assert_eq!(super::enc("Content/Ana Harita&x=ı.umap"), "Content/Ana%20Harita%26x%3D%C4%B1.umap");
    }
}
