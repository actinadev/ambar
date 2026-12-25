//! `ambar update` and *Update* in the app (DESIGN §13): is there a newer release on GitHub, and
//! putting it in the place of this program.

use crate::{net, web};
use ambar_client::Progress;
use ambar_core::{AmbarError, Code, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

const SITE: &str = "https://github.com/actinadev/ambar";
const FILE: &str = "update.json";
const LOOK_EVERY: i64 = 20 * 3600;
/// Several times the size of a release.
const MAX_DOWNLOAD: u64 = 200 << 20;
#[cfg(windows)]
const PROGRAM: &str = "ambar.exe";
#[cfg(not(windows))]
const PROGRAM: &str = "ambar";

/// This program's own file. Asked for once, at the start: Linux reports another name after the file
/// has been replaced.
static ME: LazyLock<Option<PathBuf>> = LazyLock::new(|| std::env::current_exe().ok());
/// The version this process has installed, which runs from the next start on.
static READY: Mutex<Option<String>> = Mutex::new(None);

pub fn remember_self() {
    LazyLock::force(&ME);
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// Look by itself now and then.
    auto: bool,
    /// Unix seconds of the last answer from GitHub.
    looked: i64,
    latest: Option<String>,
}

impl Default for Saved {
    fn default() -> Self {
        Saved { auto: true, looked: 0, latest: None }
    }
}

impl Saved {
    fn load(home: &Path) -> Saved {
        fs::read(home.join(FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn save(&self, home: &Path) -> Result<()> {
        fs::create_dir_all(home)?;
        crate::instance::write_private(&home.join(FILE), &serde_json::to_vec_pretty(self)?)
    }

    /// The latest release, if it is newer than this program and than what is installed already.
    fn available(&self) -> Option<&str> {
        let have = version(&READY.lock().unwrap().clone().unwrap_or_else(running))?;
        self.latest.as_deref().filter(|l| version(l).is_some_and(|l| l > have))
    }
}

/// `1.2.3` in a form that compares. Releases have no other form.
fn version(v: &str) -> Option<[u32; 3]> {
    let mut parts = v.split('.').map(|p| p.bytes().all(|b| b.is_ascii_digit()).then(|| p.parse().ok()).flatten());
    let v = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(v)
}

/// The version of this program. Tests pretend to be an older one.
fn running() -> String {
    #[cfg(debug_assertions)]
    if let Ok(v) = std::env::var("AMBAR_TEST_RUNNING") {
        return v;
    }
    env!("CARGO_PKG_VERSION").into()
}

/// Where releases are. Tests bring their own.
fn site() -> String {
    #[cfg(debug_assertions)]
    if let Ok(s) = std::env::var("AMBAR_TEST_UPDATES") {
        return s;
    }
    SITE.into()
}

fn switched_off() -> bool {
    std::env::var_os("AMBAR_NO_UPDATE_CHECK").is_some()
}

/// The archive that holds this system's program, as scripts/install.* and release.yml name it.
fn asset() -> Option<&'static str> {
    if cfg!(all(windows, target_arch = "x86_64")) {
        Some("ambar-x86_64-pc-windows-msvc.zip")
    } else if cfg!(all(target_os = "linux", target_env = "gnu", target_arch = "x86_64")) {
        Some("ambar-x86_64-unknown-linux-gnu.tar.gz")
    } else if cfg!(all(target_os = "linux", target_env = "gnu", target_arch = "aarch64")) {
        Some("ambar-aarch64-unknown-linux-gnu.tar.gz")
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("ambar-aarch64-apple-darwin.tar.gz")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("ambar-x86_64-apple-darwin.tar.gz")
    } else {
        None
    }
}

/// What the app shows. Asks nobody.
pub fn view() -> Value {
    let s = Saved::load(&ambar_client::home());
    json!({
        "auto": s.auto,
        "looked": (s.looked > 0).then_some(s.looked),
        "latest": s.latest,
        "available": s.available().is_some(),
        "notes": s.latest.as_ref().map(|v| format!("{SITE}/releases/tag/v{v}")),
        "ready": *READY.lock().unwrap(),
        "can_install": asset().is_some(),
    })
}

pub fn set_auto(auto: bool) -> Result<()> {
    let home = ambar_client::home();
    Saved { auto, ..Saved::load(&home) }.save(&home)
}

/// Asks GitHub for the latest version. By itself (`asked` false) only now and then, if at all. Blocking.
pub fn look(asked: bool) -> Result<()> {
    let home = ambar_client::home();
    let s = Saved::load(&home);
    if switched_off() {
        return match asked {
            true => Err(AmbarError::invalid("Looking for updates is switched off on this computer (AMBAR_NO_UPDATE_CHECK is set).")),
            false => Ok(()),
        };
    }
    // `abs`: a clock that was wrong once does not stop it for years.
    if !asked && (!s.auto || (crate::host::now() - s.looked).abs() < LOOK_EVERY) {
        return Ok(());
    }
    let latest = latest(&site())?;
    // Read again: the person may have switched it off meanwhile.
    Saved { looked: crate::host::now(), latest: Some(latest), ..Saved::load(&home) }.save(&home)
}

/// The version that `releases/latest` redirects to. GitHub's API would count and limit requests.
fn latest(site: &str) -> Result<String> {
    let r = web::client(Duration::from_secs(20), 0)?
        .get(format!("{site}/releases/latest"))
        .send()
        .map_err(|e| web::unreachable("GitHub", e))?;
    let to = r.headers().get("location").and_then(|l| l.to_str().ok()).unwrap_or_default();
    let found = to.rsplit_once("/releases/tag/v").map(|(_, v)| v.to_string()).filter(|v| version(v).is_some());
    found.ok_or_else(|| {
        AmbarError::new(Code::NotFound, format!("GitHub did not say which version is the latest (HTTP {}).", r.status().as_u16()))
            .hint(format!("Look at {SITE}/releases in a browser."))
    })
}

/// Downloads the latest release and puts it in the place of this program. Returns its version. Blocking.
pub fn install(progress: &dyn Progress) -> Result<String> {
    let s = Saved::load(&ambar_client::home());
    let Some(new) = s.available() else { return Err(AmbarError::invalid("There is no newer version to install.")) };
    let me = ME.as_deref().ok_or_else(|| AmbarError::internal("The place of this program is unknown."))?;
    install_to(&site(), new, me, progress)?;
    *READY.lock().unwrap() = Some(new.to_string());
    Ok(new.to_string())
}

fn install_to(site: &str, new: &str, me: &Path, progress: &dyn Progress) -> Result<()> {
    let by_hand = || format!("Download it from {SITE}/releases, or install it again as described in INSTALL.md.");
    let asset = asset().ok_or_else(|| AmbarError::invalid("There is no ready-made Ambar for this system.").hint(by_hand()))?;
    let bin = me.parent().ok_or_else(|| AmbarError::internal("The place of this program is unknown."))?;
    // Next to the program: whether it can be replaced is known before the download, and a rename is enough.
    let work = tempfile::Builder::new().prefix("ambar-update-").tempdir_in(bin).map_err(|e| {
        AmbarError::new(Code::Forbidden, format!("Ambar cannot write to {}, where it is installed: {e}.", bin.display()))
            .hint("Update it the way it was installed, or with the rights to change that folder.")
    })?;
    let web = web::client(Duration::from_secs(15 * 60), 5)?;
    let base = format!("{site}/releases/download/v{new}/{asset}");
    let get = |url: &str| {
        let r = web.get(url).send().map_err(|e| web::unreachable("GitHub", e))?;
        if !r.status().is_success() {
            let what = if r.status().as_u16() == 404 {
                format!("Ambar {new} has no download for this system (yet).")
            } else {
                format!("GitHub refused the download (HTTP {}).", r.status().as_u16())
            };
            return Err(AmbarError::new(Code::NotFound, what).hint(by_hand()));
        }
        Ok(r)
    };
    let mut sum = String::new();
    get(&format!("{base}.sha256"))?.take(4096).read_to_string(&mut sum)?;
    let want = sum.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();

    let archive = work.path().join(asset);
    let have = download(get(&base)?, &archive, progress)?;
    if want != have {
        return Err(
            AmbarError::new(Code::Corrupt, "The download is damaged (its checksum is wrong), so nothing was changed.").hint("Try again.")
        );
    }
    // Windows 10 and later have `tar` too, and it reads zip files.
    let mut tar = Command::new(net::system_exe("tar"));
    tar.arg("-xf").arg(&archive).arg("-C").arg(work.path()).arg(PROGRAM);
    let _ = net::run_with_timeout(&mut tar, Duration::from_secs(120));
    let program = work.path().join(PROGRAM);
    if !program.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(AmbarError::internal("The downloaded archive could not be unpacked, so nothing was changed.").hint(by_hand()));
    }
    try_out(&program, new)?;
    replace(&program, me)
}

/// Returns the SHA-256 of what arrived.
fn download(mut from: reqwest::blocking::Response, to: &Path, progress: &dyn Progress) -> Result<String> {
    let total = from.content_length().unwrap_or(0);
    let (mut out, mut hash, mut done) = (fs::File::create(to)?, Sha256::new(), 0u64);
    let mut buf = vec![0u8; 128 << 10];
    loop {
        let n = from
            .read(&mut buf)
            .map_err(|e| AmbarError::new(Code::Offline, format!("The download broke off: {e}.")).hint("Nothing was changed. Try again."))?;
        if n == 0 {
            break;
        }
        done += n as u64;
        if done > MAX_DOWNLOAD {
            return Err(AmbarError::internal("The download is far larger than Ambar is, so nothing was changed."));
        }
        hash.update(&buf[..n]);
        out.write_all(&buf[..n])?;
        progress.update("download", done, total.max(done));
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Starts the new program once: it runs on this computer and is the version it should be.
fn try_out(program: &Path, new: &str) -> Result<()> {
    let said = net::run_with_timeout(Command::new(program).arg("--version"), Duration::from_secs(60));
    let said = String::from_utf8_lossy(&said.unwrap_or_default()).trim().to_string();
    if said == format!("ambar {new}") {
        return Ok(());
    }
    Err(AmbarError::internal(format!("Ambar {new} does not start on this computer, so nothing was changed."))
        .hint("A virus scanner may be holding it. Try again later."))
}

#[cfg(windows)]
fn replace(new: &Path, me: &Path) -> Result<()> {
    crate::setup::put_exe(new, me)
}

#[cfg(not(windows))]
fn replace(new: &Path, me: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(new, fs::Permissions::from_mode(0o755))?;
    fs::File::open(new)?.sync_all()?;
    Ok(fs::rename(new, me)?)
}

/// Starts the app again, after this one has ended.
pub fn relaunch() {
    let Some(me) = ME.as_deref() else { return };
    let mut c = Command::new(me);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        let r = c.creation_flags(DETACHED_PROCESS).spawn();
        if let Err(e) = r {
            eprintln!("Ambar could not be started again: {e}");
        }
    }
    // The same process goes on, so a terminal that shows it stays with it.
    #[cfg(not(windows))]
    eprintln!("Ambar could not be started again: {}", std::os::unix::process::CommandExt::exec(&mut c));
}

/// `ambar update`, or with `--check` only the looking.
pub fn command(check: bool) -> Result<Value> {
    remember_self();
    look(true)?;
    let s = Saved::load(&ambar_client::home());
    let available = s.available().is_some();
    let installed = if available && !check { Some(install(&crate::term::StderrProgress::default())?) } else { None };
    Ok(json!({"installed": installed, "running": running(), "latest": s.latest, "available": available}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_numbers() {
        assert!(version("0.10.0") > version("0.9.12"));
        assert!(version("1.0.0") > version("0.99.99"));
        assert!(version(&running()).is_some(), "the running version must compare");
        for bad in ["", "1", "1.2", "1.2.3.4", "v1.2.3", "1.2.3-rc1", "1.+2.3", "1.2.", "1.2.99999999999"] {
            assert_eq!(version(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_newer_versions_are_offered() {
        let with = |l: &str| Saved { latest: Some(l.into()), ..Default::default() };
        assert!(with("99.0.0").available().is_some());
        assert!(with(&running()).available().is_none());
        assert!(with("0.0.9").available().is_none());
        assert!(with("../../evil").available().is_none());
        assert!(Saved::default().available().is_none());
    }

    #[test]
    fn it_looks_by_itself_unless_told_otherwise() {
        assert!(serde_json::from_str::<Saved>("{}").unwrap().auto);
        assert!(!serde_json::from_str::<Saved>(r#"{"auto":false}"#).unwrap().auto);
    }
}
