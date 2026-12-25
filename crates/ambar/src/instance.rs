//! One app per `AMBAR_HOME` (DESIGN §13), and what it remembers between starts.
//!
//! `app.lock` is held for the life of the app, so a crash cannot leave it behind. `app.json` says how
//! to reach the running app: its port and a secret that is good for one thing, `POST /api/app/focus`.

use ambar_core::model::{INVITE_PREFIX, SERVER_PREFIX};
use ambar_core::{AmbarError, Code, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const LOCK: &str = "app.lock";
const INFO: &str = "app.json";
const PREFS: &str = "window.json";
/// Longer than any real invite; a command line or a web page may hand us anything.
const MAX_LINK: usize = 4096;
/// How long a second start waits for the first one to answer or to end (it may be stopping its server).
const PATIENCE: Duration = Duration::from_secs(40);
pub const SECRET_HEADER: &str = "x-ambar-instance";

/// The link, if it is one the app may act on: an invite or a server link, and nothing but that.
pub fn valid_link(link: &str) -> Option<String> {
    let link = link.trim();
    if link.len() > MAX_LINK {
        return None;
    }
    let (prefix, code) = [INVITE_PREFIX, SERVER_PREFIX].iter().find_map(|p| {
        // Programs may write the scheme in capitals; the code itself is taken as it is.
        let (head, code) = link.split_at_checked(p.len())?;
        head.eq_ignore_ascii_case(p).then_some((p, code))
    })?;
    // Browsers and chat programs add a slash.
    let code = code.trim_end_matches('/');
    let ok = !code.is_empty() && code.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'='));
    ok.then(|| format!("{prefix}{code}"))
}

#[derive(Serialize, Deserialize)]
struct Info {
    pid: u32,
    port: u16,
    secret: String,
}

/// Held by the running app.
pub struct Instance {
    home: PathBuf,
    _lock: File,
    pub secret: String,
}

impl Instance {
    /// None: another app holds the lock.
    fn acquire(home: &Path) -> Result<Option<Instance>> {
        fs::create_dir_all(home)?;
        let lock = fs::OpenOptions::new().create(true).truncate(false).write(true).open(home.join(LOCK))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Ok(None),
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
        }
        // Left by an app that crashed: it must not be taken for ours.
        let _ = fs::remove_file(home.join(INFO));
        Ok(Some(Instance { home: home.to_path_buf(), _lock: lock, secret: crate::gui::rand_hex(32) }))
    }

    /// Tells later starts where this app listens.
    pub fn publish(&self, port: u16) -> Result<()> {
        let info = Info { pid: std::process::id(), port, secret: self.secret.clone() };
        write_private(&self.home.join(INFO), &serde_json::to_vec(&info)?)
    }

    /// The app is ending: later starts wait for the lock and take over.
    pub fn retire(&self) {
        let _ = fs::remove_file(self.home.join(INFO));
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.retire();
    }
}

/// Readable by this user only (on Windows by the profile folder's permissions), and never half written.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut o = fs::OpenOptions::new();
    o.create(true).truncate(true).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let r = o.open(&tmp).and_then(|mut f| f.write_all(bytes)).and_then(|()| fs::rename(&tmp, path));
    if r.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    Ok(r?)
}

/// Becomes the app of this home, or brings the running one to the front (with `link`) and returns None.
pub fn start(home: &Path, link: Option<&str>) -> Result<Option<Instance>> {
    let begin = Instant::now();
    loop {
        if let Some(i) = Instance::acquire(home)? {
            return Ok(Some(i));
        }
        if focus_running(home, link) {
            return Ok(None);
        }
        // It is still starting, or about to end.
        if begin.elapsed() > PATIENCE {
            return Err(AmbarError::new(Code::Internal, "Ambar is already running but does not answer.")
                .hint("End ambar.exe in the Task Manager (or restart the computer), then start Ambar again."));
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn focus_running(home: &Path, link: Option<&str>) -> bool {
    let Some(info) = fs::read(home.join(INFO)).ok().and_then(|b| serde_json::from_slice::<Info>(&b).ok()) else { return false };
    if !info.secret.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    // Windows lets only the program the user is working with pass on the foreground.
    #[cfg(windows)]
    crate::win::allow_foreground(info.pid);
    let body = json!({"link": link}).to_string();
    let request = format!(
        "POST /api/app/focus HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nContent-Type: application/json\r\n{SECRET_HEADER}: {}\r\nContent-Length: {}\r\n\r\n{body}",
        info.port,
        info.secret,
        body.len()
    );
    let send = || -> std::io::Result<bool> {
        let limit = Duration::from_secs(5);
        let mut s = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, info.port)), limit)?;
        s.set_read_timeout(Some(limit))?;
        s.set_write_timeout(Some(limit))?;
        s.write_all(request.as_bytes())?;
        let mut status = [0u8; 12];
        s.read_exact(&mut status)?;
        Ok(&status == b"HTTP/1.1 200")
    };
    send().unwrap_or(false)
}

/// Where the window was, and small things said only once.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// The last port: the page's own settings (theme, language) belong to its address.
    pub port: u16,
    pub place: Option<Place>,
    pub maximised: bool,
    /// The person knows that closing the window keeps the server running.
    pub told_tray: bool,
}

/// Outer position in physical pixels, inner size in logical ones (it survives a change of scale).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub x: i32,
    pub y: i32,
    pub width: f64,
    pub height: f64,
}

impl Prefs {
    pub fn load(home: &Path) -> Prefs {
        fs::read(home.join(PREFS)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    pub fn save(&self, home: &Path) {
        if let Ok(b) = serde_json::to_vec_pretty(self) {
            let _ = write_private(&home.join(PREFS), &b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ambar-inst-{name}-{}", crate::gui::rand_hex(8)));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn links_are_checked() {
        for ok in ["ambar://join/abc_-1", "ambar://server/QQ==", " ambar://join/abc/ "] {
            assert!(valid_link(ok).is_some(), "{ok}");
        }
        assert_eq!(valid_link("ambar://join/abc/").unwrap(), "ambar://join/abc");
        // The scheme in any case, the code untouched.
        assert_eq!(valid_link("AMBAR://join/aBc").unwrap(), "ambar://join/aBc");
        assert_eq!(valid_link("Ambar://Server/aBc/").unwrap(), "ambar://server/aBc");
        let long = format!("ambar://join/{}", "a".repeat(MAX_LINK));
        for bad in [
            "",
            "ambar://join/",
            "ambar://other/abc",
            "ambar:join/abc",
            "https://example.com",
            "ambar://join/a b",
            "ambar://join/a\"--public",
            "ambar://join/../x",
            "ambar://join/a%20b",
            "ambar://join/ü",
            "ambar://joiü/abc",
            &long,
        ] {
            assert_eq!(valid_link(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_crash_leaves_nothing_in_the_way() {
        let home = scratch("stale");
        fs::write(home.join(INFO), br#"{"pid":1,"port":1,"secret":"00"}"#).unwrap();
        fs::write(home.join(LOCK), b"").unwrap();
        let first = Instance::acquire(&home).unwrap().expect("nobody holds the lock");
        assert!(!home.join(INFO).exists(), "the old address is gone before anybody can use it");
        assert!(Instance::acquire(&home).unwrap().is_none());
        first.publish(4321).unwrap();
        let info: Info = serde_json::from_slice(&fs::read(home.join(INFO)).unwrap()).unwrap();
        assert_eq!((info.port, info.pid, info.secret.len()), (4321, std::process::id(), 64));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(home.join(INFO)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        drop(first);
        assert!(!home.join(INFO).exists());
        assert!(Instance::acquire(&home).unwrap().is_some());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn damaged_prefs_are_defaults() {
        let home = scratch("prefs");
        fs::write(home.join(PREFS), b"{oops").unwrap();
        assert_eq!(Prefs::load(&home), Prefs::default());
        let p = Prefs { port: 5, place: Some(Place { x: -10, y: 3, width: 900.0, height: 600.0 }), maximised: true, told_tray: true };
        p.save(&home);
        assert_eq!(Prefs::load(&home), p);
        fs::remove_dir_all(home).unwrap();
    }
}
