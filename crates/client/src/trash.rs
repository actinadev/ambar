//! `.ambar/trash/<timestamp>-<op>/<path>` + `manifest.json`: every local byte Ambar replaces or
//! removes without it being on the server ends up here. Kept 30 days or 10 GiB, oldest first; the
//! newest entry is never pruned.

use crate::fsx;
use ambar_core::model::*;
use ambar_core::paths;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const KEEP_SECS: i64 = 30 * 24 * 3600;
const KEEP_BYTES: u64 = 10 << 30;

#[derive(Serialize, Deserialize)]
struct EntryManifest {
    op: String,
    time: i64,
    files: Vec<String>,
    size: u64,
    /// False until the operation finished: the folder itself is then the list of files.
    #[serde(default)]
    complete: bool,
}

pub struct Trash {
    dir: PathBuf,
}

/// One trash entry being filled. Created on disk at the first file.
pub struct Batch<'a> {
    trash: &'a Trash,
    op: String,
    id: Option<String>,
    files: Vec<String>,
    size: u64,
    finished: bool,
}

/// `YYYYMMDD-HHMMSS` in UTC.
pub fn timestamp(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

impl Trash {
    pub fn new(dot: &Path) -> Trash {
        Trash { dir: dot.join("trash") }
    }

    pub fn begin(&self, op: &str) -> Batch<'_> {
        Batch { trash: self, op: op.to_string(), id: None, files: vec![], size: 0, finished: false }
    }

    pub fn entry_dir(&self, id: &str) -> Result<PathBuf> {
        let ok = !id.is_empty() && !id.starts_with('.') && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        let dir = self.dir.join(id);
        if !ok || !dir.is_dir() {
            return Err(AmbarError::new(Code::NotFound, format!("There is no trash entry {id:?}.")).hint("List them with `ambar trash`."));
        }
        Ok(dir)
    }

    /// Newest first.
    pub fn list(&self) -> Result<Vec<TrashEntry>> {
        let mut out = Vec::new();
        let rd = match fs::read_dir(&self.dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(e.into()),
        };
        for e in rd.flatten() {
            let id = e.file_name().to_string_lossy().into_owned();
            if !e.path().is_dir() {
                continue;
            }
            let m = fs::read(e.path().join("manifest.json")).ok().and_then(|b| serde_json::from_slice::<EntryManifest>(&b).ok());
            match m {
                Some(m) if m.complete => out.push(TrashEntry { id, op: m.op, time: m.time, files: m.files, size: m.size }),
                // Interrupted (error or kill): the folder is the truth.
                m => {
                    let (files, size) = walk_entry(&e.path());
                    if files.is_empty() {
                        continue;
                    }
                    let (op, time) = match m {
                        Some(m) => (m.op, m.time),
                        None => (
                            id.splitn(3, '-').nth(2).unwrap_or("unknown").to_string(),
                            e.metadata()
                                .ok()
                                .and_then(|m| m.modified().ok())
                                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                                .map(|d| d.as_secs() as i64)
                                .unwrap_or(0),
                        ),
                    };
                    out.push(TrashEntry { id, op, time, files, size });
                }
            }
        }
        out.sort_by(|a, b| b.time.cmp(&a.time).then(b.id.cmp(&a.id)));
        Ok(out)
    }

    pub fn prune(&self) {
        let Ok(list) = self.list() else { return };
        let now = fsx::now_secs();
        let mut total: u64 = list.iter().map(|e| e.size).sum();
        // Oldest first, never the newest.
        for e in list.iter().skip(1).rev() {
            if now - e.time > KEEP_SECS || total > KEEP_BYTES {
                if remove_tree(&self.dir.join(&e.id)).is_ok() {
                    total -= e.size;
                }
            } else {
                break;
            }
        }
    }
}

/// Files of an entry folder (project paths) and their total size.
fn walk_entry(dir: &Path) -> (Vec<String>, u64) {
    let mut files = Vec::new();
    let mut size = 0;
    for e in walkdir::WalkDir::new(dir).min_depth(1).into_iter().flatten() {
        if !e.file_type().is_file() || (e.depth() == 1 && e.file_name() == "manifest.json") {
            continue;
        }
        if let Ok(rel) = e.path().strip_prefix(dir) {
            let rel: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
            files.push(rel.join("/"));
            size += e.metadata().map(|m| m.len()).unwrap_or(0);
        }
    }
    files.sort();
    (files, size)
}

fn remove_tree(dir: &Path) -> io::Result<()> {
    // Trashed lockable files are read-only; Windows refuses to delete those.
    for e in walkdir::WalkDir::new(dir).into_iter().flatten() {
        if e.file_type().is_file() {
            let _ = fsx::set_writable(e.path(), true);
        }
    }
    fs::remove_dir_all(dir)
}

impl Batch<'_> {
    fn dir(&mut self) -> io::Result<PathBuf> {
        if self.id.is_none() {
            fs::create_dir_all(&self.trash.dir)?;
            let base = format!("{}-{}", timestamp(fsx::now_secs()), self.op);
            let mut id = base.clone();
            let mut n = 2;
            while fs::create_dir(self.trash.dir.join(&id)).is_err() {
                id = format!("{base}-{n}");
                n += 1;
                if n > 1000 {
                    return Err(io::Error::other("cannot create a trash entry"));
                }
            }
            self.id = Some(id);
            // Written now, marked incomplete: if this process dies the folder is listed by walking it.
            self.write_manifest(false)?;
        }
        Ok(self.trash.dir.join(self.id.as_ref().unwrap()))
    }

    fn target(&mut self, rel: &str) -> io::Result<(PathBuf, String)> {
        let dir = self.dir()?;
        let mut name = rel.to_string();
        let mut n = 1;
        while self.files.iter().any(|f| paths::key(f) == paths::key(&name)) {
            name = format!("{rel}.{n}");
            n += 1;
        }
        let dest = paths::to_disk(&dir, &name);
        if let Some(p) = dest.parent() {
            fs::create_dir_all(p)?;
        }
        Ok((dest, name))
    }

    /// Moves a file (same volume) into the entry under project path `rel`.
    pub fn put(&mut self, rel: &str, file: &Path) -> io::Result<()> {
        let size = fs::metadata(file)?.len();
        let (dest, name) = self.target(rel)?;
        fsx::retry(|| fs::rename(file, &dest))?;
        self.files.push(name);
        self.size += size;
        Ok(())
    }

    /// Copies a file into the entry, leaving the original where it is.
    #[cfg(test)]
    pub fn copy(&mut self, rel: &str, file: &Path) -> io::Result<()> {
        let (dest, name) = self.target(rel)?;
        let size = fs::copy(file, &dest)?;
        self.files.push(name);
        self.size += size;
        Ok(())
    }

    fn write_manifest(&self, complete: bool) -> io::Result<()> {
        let Some(id) = &self.id else { return Ok(()) };
        let m = EntryManifest { op: self.op.clone(), time: fsx::now_secs(), files: self.files.clone(), size: self.size, complete };
        fsx::write_atomic(&self.trash.dir.join(id).join("manifest.json"), &serde_json::to_vec_pretty(&m).map_err(io::Error::other)?)
    }

    /// Writes the manifest and prunes old entries. Returns the entry id, if anything was trashed.
    pub fn finish(mut self) -> Result<Option<String>> {
        self.finished = true;
        if self.id.is_none() {
            return Ok(None);
        }
        self.write_manifest(true)?;
        self.trash.prune();
        Ok(self.id.clone())
    }
}

/// An operation that stops early (an error) still leaves a complete manifest; a kill leaves an
/// incomplete one, and [`Trash::list`] then reads the folder.
impl Drop for Batch<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.write_manifest(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps() {
        assert_eq!(timestamp(0), "19700101-000000");
        assert_eq!(timestamp(1_797_984_000 + 3_661), "20261223-010101");
        assert_eq!(timestamp(951_782_400), "20000229-000000");
    }

    /// An operation that fails half way, or is killed, still lists (and so can restore) what it
    /// trashed.
    #[test]
    fn interrupted_entries_are_listed() {
        let d = tempfile::tempdir().unwrap();
        let t = Trash::new(d.path());
        let src = d.path().join("x");
        fs::write(&src, b"early").unwrap();
        {
            let mut b = t.begin("revert");
            b.put("Maps/A.umap", &src).unwrap();
            // Dropped without finish(): an early `?` return.
        }
        fs::write(&src, b"killed").unwrap();
        let mut b = t.begin("sync");
        b.put("Maps/B.umap", &src).unwrap();
        std::mem::forget(b);
        let list = t.list().unwrap();
        let mut files: Vec<(String, Vec<String>)> = list.iter().map(|e| (e.op.clone(), e.files.clone())).collect();
        files.sort();
        assert_eq!(files, vec![("revert".into(), vec!["Maps/A.umap".to_string()]), ("sync".into(), vec!["Maps/B.umap".to_string()])]);
        let killed = list.iter().find(|e| e.op == "sync").unwrap();
        assert_eq!(killed.size, 6);
        assert!(t.entry_dir(&killed.id).is_ok());
    }

    #[test]
    fn entries_hold_files_and_old_ones_are_pruned() {
        let d = tempfile::tempdir().unwrap();
        let t = Trash::new(d.path());
        let src = d.path().join("x");
        fs::write(&src, b"mine").unwrap();
        fsx::set_writable(&src, false).unwrap();
        let mut b = t.begin("revert");
        b.put("Content/Ev.uasset", &src).unwrap();
        fs::write(&src, b"again").unwrap();
        b.copy("content/ev.uasset", &src).unwrap();
        let id = b.finish().unwrap().unwrap();
        let dir = t.entry_dir(&id).unwrap();
        assert_eq!(fs::read(dir.join("Content/Ev.uasset")).unwrap(), b"mine");
        assert_eq!(t.list().unwrap()[0].files, vec!["Content/Ev.uasset", "content/ev.uasset.1"]);
        assert!(t.begin("sync").finish().unwrap().is_none());
        assert!(t.entry_dir("../x").is_err());
        // Age the entry: it is the newest, so it stays; a newer one makes it go.
        let m = dir.join("manifest.json");
        let mut em: EntryManifest = serde_json::from_slice(&fs::read(&m).unwrap()).unwrap();
        em.time -= KEEP_SECS + 10;
        fs::write(&m, serde_json::to_vec(&em).unwrap()).unwrap();
        t.prune();
        assert!(dir.exists());
        let mut b = t.begin("sync");
        b.copy("a", &src).unwrap();
        b.finish().unwrap();
        assert!(!dir.exists());
    }
}
