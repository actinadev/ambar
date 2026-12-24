//! A real server on a free loopback port and a minimal pinned-certificate client.
#![allow(dead_code)]

use ambar_core::chunk;
use ambar_core::model::*;
use ambar_server::Server;
use base64::Engine as _;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct Harness {
    pub dir: tempfile::TempDir,
    pub server: Option<Arc<Server>>,
    pub port: u16,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Harness {
    pub fn new() -> Harness {
        let dir = tempfile::Builder::new().prefix("ambar-server-test").tempdir().unwrap();
        Server::init(&dir.path().join("data"), "Test server").unwrap();
        let mut h = Harness { dir, server: None, port: 0, stop: None, thread: None };
        h.start();
        h
    }

    pub fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    pub fn server(&self) -> &Arc<Server> {
        self.server.as_ref().expect("running")
    }

    pub fn start(&mut self) {
        let server = Server::open(&self.data()).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        self.port = listener.local_addr().unwrap().port();
        server.set_advertised(vec!["127.0.0.1".into()], self.port);
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let s = server.clone();
        self.thread = Some(std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
            rt.block_on(s.serve_listeners(vec![listener], async {
                let _ = rx.await;
            }))
            .unwrap();
        }));
        self.server = Some(server);
        self.stop = Some(tx);
    }

    /// Stops serving and releases the data directory.
    pub fn stop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
        if let Some(t) = self.thread.take() {
            t.join().unwrap();
        }
        self.server = None;
    }

    pub fn client(&self, token: Option<&str>) -> Api {
        Api::new(self.port, &self.server().fingerprint(), token)
    }

    /// Invites `name` with `role` through the host's own API and joins.
    pub fn join(&self, name: &str, role: Role) -> Api {
        let inv = self.server().create_invite(InviteRequest { name: name.into(), role, days: None, reset: false }).unwrap();
        let link = InviteLink::decode(&inv.link).unwrap();
        assert_eq!(link.port, self.port);
        assert_eq!(link.fingerprint, self.server().fingerprint());
        let anon = self.client(None);
        let r: JoinReply = anon.post("/v1/join", &join_req(&link.code, None)).unwrap();
        assert_eq!(r.user.name, name);
        self.client(Some(&r.token))
    }

    /// An admin client and a fresh project.
    pub fn admin_project(&self) -> (Api, i64) {
        let admin = self.join("Boss", Role::Admin);
        let p: ProjectInfo = admin
            .post("/v1/projects", &CreateProject { name: "Game".into(), engine: Engine::Unreal, lock_patterns: vec!["*.uasset".into()] })
            .unwrap();
        (admin, p.id)
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Everybody's password unless a test says otherwise.
pub const PASSWORD: &str = "test horse battery";

pub fn join_req(code: &str, name: Option<&str>) -> JoinRequest {
    JoinRequest {
        code: code.into(),
        name: name.map(Into::into),
        device: "test-pc".into(),
        protocol: PROTOCOL_VERSION,
        password: Some(Secret(PASSWORD.into())),
        remember: true,
    }
}

#[derive(Debug)]
struct Pinned(String, Arc<CryptoProvider>);

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let fp = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(cert.as_ref()));
        if fp == self.0 { Ok(ServerCertVerified::assertion()) } else { Err(rustls::Error::General("not the pinned certificate".into())) }
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.1.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.1.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.1.signature_verification_algorithms.supported_schemes()
    }
}

#[derive(Clone)]
pub struct Api {
    http: reqwest::blocking::Client,
    tls: rustls::ClientConfig,
    base: String,
    token: Option<String>,
}

pub type R<T> = Result<T, AmbarError>;

impl Api {
    pub fn new(port: u16, fingerprint: &str, token: Option<&str>) -> Api {
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let cfg = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned(fingerprint.into(), provider)))
            .with_no_client_auth();
        let http = reqwest::blocking::Client::builder().timeout(None).tls_backend_preconfigured(cfg.clone()).build().unwrap();
        Api { http, tls: cfg, base: format!("https://127.0.0.1:{port}"), token: token.map(Into::into) }
    }

    /// The same client against a restarted server.
    pub fn at_port(&self, port: u16) -> Api {
        Api { base: format!("https://127.0.0.1:{port}"), ..self.clone() }
    }

    pub fn with_token(&self, token: Option<&str>) -> Api {
        Api { token: token.map(Into::into), ..self.clone() }
    }

    /// The same client with a deadline per request.
    pub fn with_timeout(&self, t: std::time::Duration) -> Api {
        let http = reqwest::blocking::Client::builder().timeout(t).tls_backend_preconfigured(self.tls.clone()).build().unwrap();
        Api { http, ..self.clone() }
    }

    /// The same client seen by the server at another loopback address.
    pub fn at_address(&self, ip: std::net::Ipv4Addr) -> Api {
        let http = reqwest::blocking::Client::builder()
            .timeout(None)
            .local_address(std::net::IpAddr::V4(ip))
            .tls_backend_preconfigured(self.tls.clone())
            .build()
            .unwrap();
        Api { http, ..self.clone() }
    }

    pub fn login(&self, user: &str, password: &str) -> R<JoinReply> {
        let req = LoginRequest {
            user: user.into(),
            password: Secret(password.into()),
            remember: true,
            device: "other-pc".into(),
            protocol: PROTOCOL_VERSION,
        };
        self.post("/v1/login", &req)
    }

    fn send(&self, rb: reqwest::blocking::RequestBuilder) -> R<Vec<u8>> {
        let rb = match &self.token {
            Some(t) => rb.bearer_auth(t),
            None => rb,
        };
        let resp = rb.send().map_err(|e| AmbarError::new(Code::Offline, e.to_string()))?;
        let status = resp.status();
        let body = resp.bytes().map_err(|e| AmbarError::new(Code::Offline, e.to_string()))?.to_vec();
        if status.is_success() {
            Ok(body)
        } else {
            let e: ErrorBody = serde_json::from_slice(&body)
                .unwrap_or_else(|_| panic!("error body is not JSON ({status}): {}", String::from_utf8_lossy(&body)));
            assert_eq!(e.error.code.http_status(), status.as_u16(), "status matches code");
            Err(e.error)
        }
    }

    pub fn get<T: DeserializeOwned>(&self, path: &str) -> R<T> {
        Ok(serde_json::from_slice(&self.send(self.http.get(format!("{}{path}", self.base)))?).unwrap())
    }
    pub fn post<B: Serialize, T: DeserializeOwned>(&self, path: &str, body: &B) -> R<T> {
        Ok(serde_json::from_slice(&self.send(self.http.post(format!("{}{path}", self.base)).json(body))?).unwrap())
    }
    pub fn patch<B: Serialize, T: DeserializeOwned>(&self, path: &str, body: &B) -> R<T> {
        Ok(serde_json::from_slice(&self.send(self.http.patch(format!("{}{path}", self.base)).json(body))?).unwrap())
    }
    pub fn delete(&self, path: &str) -> R<()> {
        self.send(self.http.delete(format!("{}{path}", self.base))).map(drop)
    }
    pub fn post_raw(&self, path: &str, body: Vec<u8>) -> R<Vec<u8>> {
        self.send(self.http.post(format!("{}{path}", self.base)).body(body))
    }
    /// Streams the body from `reader` (chunked, no length announced).
    pub fn post_reader(&self, path: &str, reader: impl std::io::Read + Send + 'static) -> R<Vec<u8>> {
        self.send(self.http.post(format!("{}{path}", self.base)).body(reqwest::blocking::Body::new(reader)))
    }

    // ── project helpers ──

    pub fn upload(&self, p: i64, data: &[u8]) -> Manifest {
        let (m, frames) = frames(data);
        let _: serde_json::Value = serde_json::from_slice(&self.post_raw(&format!("/v1/projects/{p}/chunks"), frames).unwrap()).unwrap();
        m
    }

    pub fn submit(&self, p: i64, ws: &str, files: Vec<SubmitFile>) -> R<u64> {
        self.submit_nonce(p, ws, files, &nonce())
    }

    pub fn submit_nonce(&self, p: i64, ws: &str, files: Vec<SubmitFile>, nonce: &str) -> R<u64> {
        let req =
            SubmitRequest { workspace: ws.into(), message: "test".into(), files, agent: None, keep_locks: false, nonce: nonce.into() };
        self.post::<_, SubmitReply>(&format!("/v1/projects/{p}/submit"), &req).map(|r| r.change)
    }

    pub fn lock(&self, p: i64, ws: &str, path: &str, base_rev: u64) -> LockReply {
        let req =
            LockRequest { workspace: ws.into(), device: "pc".into(), agent: None, files: vec![LockFile { path: path.into(), base_rev }] };
        self.post(&format!("/v1/projects/{p}/lock"), &req).unwrap()
    }

    pub fn tree(&self, p: i64, query: &str) -> R<Tree> {
        self.get(&format!("/v1/projects/{p}/tree{query}"))
    }

    pub fn poll(&self, p: i64) -> Poll {
        self.get(&format!("/v1/projects/{p}/poll")).unwrap()
    }
}

pub fn nonce() -> String {
    let mut b = [0u8; 16];
    rand::fill(&mut b[..]);
    hex::encode(b)
}

/// The manifest of `data` and its chunks as a frame body.
pub fn frames(data: &[u8]) -> (Manifest, Vec<u8>) {
    let mut body = Vec::new();
    let m = chunk::split(data, |r, raw| {
        chunk::write_frame(&mut body, &chunk::parse_id(&r.id)?, &chunk::compress(&raw)?);
        Ok(())
    })
    .unwrap();
    (m, body)
}

pub fn noise(len: usize, mut x: u64) -> Vec<u8> {
    x |= 1;
    let mut v = Vec::with_capacity(len + 8);
    while v.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        v.extend_from_slice(&x.to_le_bytes());
    }
    v.truncate(len);
    v
}

pub fn add(path: &str, m: &Manifest) -> SubmitFile {
    SubmitFile { path: path.into(), op: FileOp::Add, base_rev: 0, manifest: Some(m.clone()), moved_from: None }
}
pub fn edit(path: &str, base_rev: u64, m: &Manifest) -> SubmitFile {
    SubmitFile { path: path.into(), op: FileOp::Edit, base_rev, manifest: Some(m.clone()), moved_from: None }
}
pub fn del(path: &str, base_rev: u64) -> SubmitFile {
    SubmitFile { path: path.into(), op: FileOp::Delete, base_rev, manifest: None, moved_from: None }
}

pub fn codes(e: &AmbarError) -> Vec<(String, Code)> {
    let mut v: Vec<_> = e.paths.iter().map(|p| (p.path.clone(), p.code)).collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

pub fn objects_file(data: &Path, id: &str) -> PathBuf {
    data.join("objects").join(&id[..2]).join(id)
}

fn small_db(data: &Path) -> rusqlite::Connection {
    let c = rusqlite::Connection::open(data.join("small.db")).unwrap();
    c.busy_timeout(std::time::Duration::from_secs(10)).unwrap();
    c
}

/// The bytes of a chunk kept in small.db.
pub fn small_blob(data: &Path, id: &str) -> Option<Vec<u8>> {
    small_db(data).query_row("SELECT data FROM blobs WHERE id = ?1", [hex::decode(id).unwrap()], |r| r.get(0)).ok()
}

pub fn set_small_blob(data: &Path, id: &str, bytes: &[u8]) {
    small_db(data)
        .execute("INSERT OR REPLACE INTO blobs (id, data) VALUES (?1, ?2)", rusqlite::params![hex::decode(id).unwrap(), bytes])
        .unwrap();
}

pub fn delete_small_blob(data: &Path, id: &str) {
    small_db(data).execute("DELETE FROM blobs WHERE id = ?1", [hex::decode(id).unwrap()]).unwrap();
}

/// A request body that sends `first`, then waits for a signal before sending `rest`. Dropping the
/// sender ends the body early.
pub struct Gated {
    first: std::io::Cursor<Vec<u8>>,
    rest: std::io::Cursor<Vec<u8>>,
    gate: Option<std::sync::mpsc::Receiver<()>>,
}

impl Gated {
    pub fn new(body: Vec<u8>, split: usize) -> (Gated, std::sync::mpsc::Sender<()>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let rest = body[split..].to_vec();
        let mut first = body;
        first.truncate(split);
        (Gated { first: std::io::Cursor::new(first), rest: std::io::Cursor::new(rest), gate: Some(rx) }, tx)
    }
}

impl std::io::Read for Gated {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.first.read(buf)?;
        if n > 0 {
            return Ok(n);
        }
        if let Some(rx) = self.gate.take()
            && rx.recv().is_err()
        {
            self.rest = std::io::Cursor::new(Vec::new());
        }
        self.rest.read(buf)
    }
}
