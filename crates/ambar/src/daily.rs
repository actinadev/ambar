//! The daily backup of the server this computer hosts (DESIGN §6, *What a host does by itself*).

use crate::host::{HostConfig, daily_backup_view, now, settings, update_config};
use ambar_core::model::MaintenanceReport;
use ambar_core::{AmbarError, Code, Result};
use ambar_server::maintenance;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Less than a day, so that a PC that is switched on every evening makes one every evening.
const EVERY: i64 = 20 * 3600;
const RETRY: i64 = 3600;

/// Part of `<data>/host.json`. Times are Unix seconds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyBackup {
    pub to: PathBuf,
    /// The last one that succeeded.
    #[serde(default)]
    pub last: Option<i64>,
    /// When the last automatic one began, however it ended.
    #[serde(default)]
    pub tried: Option<i64>,
    /// Why there was none since `last`, or what the last one could not save.
    #[serde(default)]
    pub error: Option<AmbarError>,
}

impl DailyBackup {
    pub fn due(&self, now: i64) -> bool {
        // A time in the future comes from a clock that was wrong; waiting for it could take years.
        let over = |t: Option<i64>, secs| t.is_none_or(|t| !(-RETRY..secs).contains(&(now - t)));
        over(self.last, EVERY) && over(self.tried, RETRY)
    }
}

/// The op `backup`: one now if there is a `to`, and the daily one switched on or off.
pub fn op(data: &Path, to: Option<PathBuf>, daily: Option<bool>) -> Result<Value> {
    if daily.is_some() {
        // Found out before a backup that may take long.
        settings(data)?;
    }
    if daily == Some(false) {
        update_config(data, |c| c.daily_backup = None)?;
    }
    let mut out = match to {
        Some(to) => {
            let to = std::path::absolute(to)?;
            let r = maintenance::backup(data, &to)?;
            if daily == Some(true) {
                let new = DailyBackup { to: to.clone(), last: Some(now()), tried: None, error: None };
                update_config(data, |c| c.daily_backup = Some(new))?;
            }
            // Without host settings (a server that was never hosted) there is no reminder to calm.
            let _ = record(data, &to, &Ok(r.clone()));
            serde_json::to_value(r).map_err(AmbarError::internal)?
        }
        None if daily == Some(false) => json!({}),
        None => return Err(AmbarError::invalid("backup needs a destination: --to DIR")),
    };
    if daily.is_some() {
        out["daily"] = daily_backup_view(data, &settings(data)?);
    }
    Ok(out)
}

/// Remembers how a backup to `to` ended, also for the daily one if that is its folder.
fn record(data: &Path, to: &Path, r: &Result<MaintenanceReport>) -> Result<HostConfig> {
    update_config(data, |c| {
        if r.as_ref().is_ok_and(|r| r.problems.is_empty()) {
            // Shown by the app, which reminds when there is no recent backup.
            c.last_backup = Some(now());
        }
        let Some(d) = c.daily_backup.as_mut().filter(|d| same_folder(&d.to, to)) else { return };
        match r {
            Ok(r) => (d.last, d.tried, d.error) = (Some(now()), None, r.problems.first().map(|p| incomplete(p))),
            Err(e) => d.error = Some(e.clone()),
        }
    })
}

fn incomplete(problem: &str) -> AmbarError {
    AmbarError::new(Code::Corrupt, format!("The backup was made, but something is damaged on the server and could not be saved: {problem}"))
        .hint("Run `ambar verify` on this computer to see everything that is damaged.")
}

fn same_folder(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Whether a broken disk would take both. False when that cannot be told, for example because the
/// backup disk is not connected.
pub fn same_disk(a: &Path, b: &Path) -> bool {
    disk(a).is_some_and(|d| Some(d) == disk(b))
}

/// The drive letter or network share. Without looking at it: a share that is away takes seconds.
#[cfg(windows)]
fn disk(p: &Path) -> Option<String> {
    use std::path::{Component, Prefix};
    let p = std::path::absolute(p).ok()?;
    let Component::Prefix(prefix) = p.components().next()? else { return None };
    match prefix.kind() {
        Prefix::Disk(d) | Prefix::VerbatimDisk(d) => Some(char::from(d).to_ascii_uppercase().to_string()),
        Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
            Some(format!(r"{}\{}", server.to_string_lossy(), share.to_string_lossy()).to_lowercase())
        }
        _ => None,
    }
}

#[cfg(not(windows))]
fn disk(p: &Path) -> Option<u64> {
    std::fs::metadata(p).ok().map(|m| std::os::unix::fs::MetadataExt::dev(&m))
}

/// One automatic backup at a time, also when the host is stopped and started meanwhile.
static BUSY: AtomicBool = AtomicBool::new(false);

struct Busy;

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::SeqCst);
    }
}

/// Starts the daily backup if it is time. It runs in a thread of its own that nobody waits for:
/// stopping the host or closing the program ends it, which leaves the previous backup complete.
pub fn start_if_due(data: &Path, cfg: &HostConfig) {
    if !cfg.daily_backup.as_ref().is_some_and(|d| d.due(now())) || BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    let (busy, data) = (Busy, data.to_path_buf());
    let started = std::thread::Builder::new().name("daily-backup".into()).spawn(move || {
        let _busy = busy;
        if let Err(e) = automatic(&data) {
            tracing::warn!("daily backup: {}", e.message);
        }
    });
    if let Err(e) = started {
        tracing::warn!("daily backup: {e}");
    }
}

/// An error here means that host.json could not be written; everything else is recorded in it.
fn automatic(data: &Path) -> Result<()> {
    let mut to = None;
    // On what is on disk now: it may have been switched off, or made by hand a moment ago. Written
    // before it starts, so that one that takes the program down with it is not repeated at once.
    update_config(data, |c| {
        if let Some(d) = c.daily_backup.as_mut().filter(|d| d.due(now())) {
            d.tried = Some(now());
            to = Some(d.to.clone());
        }
    })?;
    let Some(to) = to else { return Ok(()) };
    let r = std::panic::catch_unwind(|| maintenance::backup_again(data, &to))
        .unwrap_or_else(|_| Err(AmbarError::internal("The backup stopped because of an error in Ambar.")));
    record(data, &to, &r).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::read_config;
    use ambar_server::Server;

    fn daily(to: &Path, last: Option<i64>, tried: Option<i64>) -> DailyBackup {
        DailyBackup { to: to.into(), last, tried, error: None }
    }

    #[test]
    fn due_every_evening_and_hourly_after_a_failure() {
        let now = 1_800_000_000;
        let due = |last: Option<i64>, tried: Option<i64>| daily(Path::new("x"), last.map(|s| now - s), tried.map(|s| now - s)).due(now);
        assert!(due(None, None));
        assert!(!due(Some(0), None) && !due(Some(EVERY - 1), None) && due(Some(EVERY), None));
        // Failed (or interrupted) since the last good one.
        assert!(!due(Some(EVERY + 60), Some(0)) && !due(None, Some(RETRY - 1)));
        assert!(due(Some(EVERY + RETRY), Some(RETRY)) && due(None, Some(RETRY)));
        // The clock was set back a little, or had been years ahead.
        assert!(!due(Some(-120), None));
        assert!(due(Some(-3 * 365 * 86400), None) && due(None, Some(-86400)));
    }

    /// A server that was hosted before, without running one.
    fn hosted(dir: &Path, name: &str) -> PathBuf {
        let data = dir.join(name);
        Server::init(&data, name).unwrap();
        std::fs::write(data.join("host.json"), r#"{"name":"S","user":"u","port":7421}"#).unwrap();
        data
    }

    fn stored(data: &Path) -> DailyBackup {
        read_config(data).unwrap().daily_backup.unwrap()
    }

    #[test]
    fn switched_on_by_hand_and_kept_up_by_itself() {
        let tmp = tempfile::tempdir().unwrap();
        let (data, to) = (hosted(tmp.path(), "data"), tmp.path().join("new").join("backup"));
        let other = hosted(tmp.path(), "other");

        // Nothing is stored unless the first one succeeds.
        assert_eq!(op(&data, None, Some(true)).unwrap_err().code, Code::Invalid);
        assert_eq!(op(&data, Some(other.clone()), Some(true)).unwrap_err().code, Code::AlreadyExists);
        assert!(read_config(&data).unwrap().daily_backup.is_none());
        let r = op(&data, Some(to.clone()), Some(true)).unwrap();
        assert_eq!((r["daily"]["to"].as_str(), &r["daily"]["error"]), (to.to_str(), &Value::Null), "{r}");
        assert_eq!(r["daily"]["same_disk"], true);
        assert!(r["chunks"].is_u64() && r["daily"]["last"].as_i64().unwrap() > 0);
        assert!(!to.join("host.json").exists(), "a backup holds no webhook");

        let set = |last: i64, tried: Option<i64>, error: bool| {
            update_config(&data, |c| {
                c.last_backup = None;
                let d = c.daily_backup.as_mut().unwrap();
                (d.last, d.tried, d.error) = (Some(last), tried, error.then(|| AmbarError::internal("old")));
            })
            .unwrap();
        };
        // By hand to the same folder, written in another way: that counts. To another one: it does not.
        set(5, Some(now()), true);
        op(&data, Some(tmp.path().join("elsewhere")), None).unwrap();
        assert!(stored(&data).last == Some(5) && stored(&data).error.is_some());
        let r = op(&data, Some(to.join("..").join("backup")), None).unwrap();
        assert!(r.get("daily").is_none(), "{r}");
        let d = stored(&data);
        assert!(d.last > Some(5) && d.tried.is_none() && d.error.is_none(), "{d:?}");

        // By itself, when it is due.
        automatic(&data).unwrap();
        assert!(stored(&data).tried.is_none(), "not due");
        set(5, None, true);
        automatic(&data).unwrap();
        let d = stored(&data);
        assert!(d.last > Some(5) && d.error.is_none() && read_config(&data).unwrap().last_backup.is_some(), "{d:?}");

        // The disk is not there: nothing is created, the reason is kept, the next try is in an hour.
        let away = tmp.path().join("away");
        std::fs::rename(tmp.path().join("new"), &away).unwrap();
        set(5, None, false);
        automatic(&data).unwrap();
        let d = stored(&data);
        assert_eq!((d.last, d.error.as_ref().map(|e| e.code)), (Some(5), Some(Code::NotFound)), "{d:?}");
        assert!(!d.due(now()) && d.due(now() + RETRY) && !tmp.path().join("new").exists());
        // Another server's folder has its place.
        std::fs::create_dir(tmp.path().join("new")).unwrap();
        std::fs::rename(&other, &to).unwrap();
        set(5, None, false);
        automatic(&data).unwrap();
        assert_eq!(stored(&data).error.unwrap().code, Code::AlreadyExists);

        let r = op(&data, None, Some(false)).unwrap();
        assert_eq!(r, json!({"daily": null}));
        assert!(read_config(&data).unwrap().daily_backup.is_none());
        automatic(&data).unwrap();
    }

    #[test]
    fn disks() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        assert!(same_disk(&a, &b));
        #[cfg(windows)]
        {
            let same = |a: &str, b: &str| same_disk(Path::new(a), Path::new(b));
            assert!(same(r"C:\data", r"c:/backup") && same(r"C:\data", r"\\?\C:\backup") && same(r"\\nas\x\a", r"\\NAS\X\b"));
            assert!(!same(r"C:\data", r"E:\backup") && !same(r"C:\data", r"\\nas\c\b") && !same(r"\\nas\x\a", r"\\nas\y\a"));
        }
        #[cfg(unix)]
        assert!(!same_disk(&a, &tmp.path().join("not there")));
    }

    /// Chunks that are lost on the server do not end the daily backup, but are not kept quiet.
    #[test]
    fn a_backup_with_problems_counts_and_says_so() {
        let tmp = tempfile::tempdir().unwrap();
        let (data, to) = (hosted(tmp.path(), "data"), tmp.path().join("backup"));
        update_config(&data, |c| c.daily_backup = Some(daily(&to, None, None))).unwrap();
        let r = MaintenanceReport { chunks: 1, bytes: 1, copied: 0, removed: 0, problems: vec!["chunk ab: gone".into()] };
        record(&data, &to, &Ok(r)).unwrap();
        let c = read_config(&data).unwrap();
        let d = c.daily_backup.unwrap();
        let e = d.error.unwrap();
        assert!(e.code == Code::Corrupt && e.message.contains("chunk ab"), "{e:?}");
        assert!(d.last.is_some() && c.last_backup.is_none());
    }

    #[test]
    fn a_panic_does_not_block_the_next_one() {
        // Not through `start_if_due`: BUSY belongs to the whole process, and so to other tests.
        let r = std::thread::spawn(|| {
            let _busy = Busy;
            panic!("on purpose");
        })
        .join();
        assert!(r.is_err() && !BUSY.load(Ordering::SeqCst));
    }
}
