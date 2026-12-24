//! A real server on loopback and helpers. Every user gets its own home, so several users share a process.

#![allow(dead_code)]

use ambar_client::{Ctx, Home, SubmitOpts, Workspace};
use ambar_core::model::*;
use ambar_server::Server;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Everybody's password unless a test says otherwise.
pub const PASSWORD: &str = "test horse battery";

pub fn secret(p: &str) -> Secret {
    Secret(p.into())
}

pub struct TestServer {
    pub dir: tempfile::TempDir,
    pub port: u16,
    pub server: Option<Arc<Server>>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl TestServer {
    pub fn start() -> TestServer {
        Self::start_claiming(None)
    }

    /// `id`: the server id it claims to have, instead of its own.
    pub fn start_claiming(id: Option<&str>) -> TestServer {
        let dir = tempfile::tempdir().unwrap();
        Server::init(&dir.path().join("data"), "Test server").unwrap();
        if let Some(id) = id {
            let p = dir.path().join("data/server.json");
            let mut v: serde_json::Value = serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();
            v["id"] = id.into();
            fs::write(&p, serde_json::to_vec(&v).unwrap()).unwrap();
        }
        let mut t = TestServer { dir, port: 0, server: None, stop: None, thread: None };
        t.run();
        t
    }

    fn run(&mut self) {
        let server = Server::open(&self.dir.path().join("data")).unwrap();
        let mut listener = None;
        for _ in 0..100 {
            match std::net::TcpListener::bind(("127.0.0.1", self.port)) {
                Ok(l) => {
                    listener = Some(l);
                    break;
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
            }
        }
        let listener = listener.expect("bind");
        self.port = listener.local_addr().unwrap().port();
        server.set_advertised(vec!["127.0.0.1".into()], self.port);
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let s = server.clone();
        self.thread = Some(std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
            rt.block_on(async move {
                s.serve_listeners(vec![listener], async move {
                    let _ = rx.await;
                })
                .await
                .unwrap();
            });
        }));
        self.stop = Some(tx);
        self.server = Some(server);
    }

    pub fn stop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        // The process lock on the data directory goes with the last reference.
        self.server = None;
    }

    pub fn restart(&mut self) {
        self.stop();
        self.run();
    }

    pub fn server(&self) -> &Server {
        self.server.as_ref().unwrap()
    }

    /// A user with their own home, joined through an invite.
    pub fn user(&self, name: &str, role: Role) -> Home {
        let home = Home::at(self.dir.path().join("homes").join(name));
        let inv = self.server().create_invite(InviteRequest { name: name.into(), role, days: None, reset: false }).unwrap();
        let entry = home.join(&inv.link, None, Some(&secret(PASSWORD)), true).unwrap();
        assert_eq!(entry.user, name);
        home
    }

    pub fn folder(&self, name: &str) -> PathBuf {
        let p = self.dir.path().join("ws").join(name);
        fs::create_dir_all(&p).unwrap();
        p
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn ctx() -> Ctx {
    Ctx::default()
}

pub fn create(home: &Home, dir: &Path, name: &str, engine: Engine) -> Workspace {
    Workspace::create_in(home, dir, Some(name), Some(engine), None, ctx()).unwrap()
}

pub fn clone(home: &Home, project: &str, dir: &Path) -> (Workspace, SyncReport) {
    Workspace::clone_in(home, project, dir, None, ctx()).unwrap()
}

pub fn write(root: &Path, rel: &str, bytes: &[u8]) {
    let p = ambar_core::paths::to_disk(root, rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    if p.exists() {
        let mut perm = fs::metadata(&p).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        fs::set_permissions(&p, perm).unwrap();
    }
    fs::write(p, bytes).unwrap();
}

pub fn read(root: &Path, rel: &str) -> Vec<u8> {
    fs::read(ambar_core::paths::to_disk(root, rel)).unwrap()
}

pub fn exists(root: &Path, rel: &str) -> bool {
    ambar_core::paths::to_disk(root, rel).exists()
}

pub fn readonly(root: &Path, rel: &str) -> bool {
    let m = fs::metadata(ambar_core::paths::to_disk(root, rel)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        m.permissions().mode() & 0o222 == 0
    }
    #[cfg(not(unix))]
    m.permissions().readonly()
}

pub fn p(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

pub fn submit(ws: &Workspace, msg: &str) -> SubmitReport {
    ws.submit(msg, &[], SubmitOpts::default()).unwrap()
}

pub fn sync(ws: &Workspace) -> SyncReport {
    let r = ws.sync(&[], None).unwrap();
    assert!(r.skipped.is_empty(), "skipped: {:?}", r.skipped);
    r
}

/// Changed paths and their states, sorted.
pub fn changes(ws: &Workspace) -> Vec<(String, FileState)> {
    let s = ws.status(&[], false).unwrap();
    let mut v: Vec<(String, FileState)> = s.changes.iter().map(|f| (f.path.clone(), f.state)).collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

/// Deterministic noise.
pub fn noise(len: usize, mut x: u64) -> Vec<u8> {
    let mut v = Vec::with_capacity(len + 8);
    x = x.wrapping_mul(2).wrapping_add(1);
    while v.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        v.extend_from_slice(&x.to_le_bytes());
    }
    v.truncate(len);
    v
}

/// Every file of a trash entry folder, recursively: (relative path, bytes).
pub fn trash_contents(root: &Path) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let dir = root.join(".ambar").join("trash");
    let mut stack = vec![dir];
    while let Some(d) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let path = e.path();
            if path.is_dir() {
                stack.push(path);
            } else if e.file_name() != "manifest.json" {
                out.push(fs::read(&path).unwrap());
            }
        }
    }
    out
}

/// Trashed contents that `ambar trash` lists, and so `ambar restore` can bring back.
#[allow(dead_code)]
pub fn restorable_trash(ws: &ambar_client::Workspace) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for e in ws.trash().unwrap() {
        let dir = ws.root().join(".ambar").join("trash").join(&e.id);
        for f in &e.files {
            if let Ok(b) = fs::read(ambar_core::paths::to_disk(&dir, f)) {
                out.push(b);
            }
        }
    }
    out
}
