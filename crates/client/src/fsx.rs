//! File system primitives. Everything that replaces or removes a file in a workspace goes through
//! [`put`], which moves the old file aside first, checks it is what the caller believes it is, and
//! hands it back so that the caller decides between deleting it and trashing it.

use ambar_core::chunk;
use ambar_core::model::*;
use ambar_core::paths;
use std::fs::{self, File, Metadata};
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub fn now_ns() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as i64).unwrap_or(0)
}

pub fn now_secs() -> i64 {
    now_ns() / 1_000_000_000
}

pub fn mtime_ns(m: &Metadata) -> i64 {
    match m.modified() {
        Ok(t) => match t.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_nanos() as i64,
            Err(e) => -(e.duration().as_nanos() as i64),
        },
        Err(_) => -1,
    }
}

pub fn is_readonly(m: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        m.permissions().mode() & 0o222 == 0
    }
    #[cfg(not(unix))]
    {
        m.permissions().readonly()
    }
}

/// Sets or clears the read-only attribute (Windows) or the write bits (Unix).
pub fn set_writable(path: &Path, writable: bool) -> io::Result<()> {
    let m = fs::symlink_metadata(path)?;
    if !m.is_file() || is_readonly(&m) != writable {
        return Ok(());
    }
    let mut p = m.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = p.mode();
        p.set_mode(if writable { mode | 0o200 } else { mode & !0o222 });
    }
    #[cfg(not(unix))]
    p.set_readonly(!writable);
    fs::set_permissions(path, p)
}

/// Marks a folder hidden on Windows; dot folders are hidden elsewhere already.
pub fn hide(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, GetFileAttributesW, SetFileAttributesW};
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives both calls.
        unsafe {
            let attrs = GetFileAttributesW(wide.as_ptr());
            if attrs != u32::MAX {
                SetFileAttributesW(wide.as_ptr(), attrs | FILE_ATTRIBUTE_HIDDEN);
            }
        }
    }
    #[cfg(not(windows))]
    let _ = path;
}

/// Another program has the file open (Windows sharing rules), or it is otherwise busy.
pub fn in_use(e: &io::Error) -> bool {
    if cfg!(windows) {
        // ACCESS_DENIED, SHARING_VIOLATION, LOCK_VIOLATION, USER_MAPPED_FILE
        matches!(e.raw_os_error(), Some(5 | 32 | 33 | 1224))
    } else {
        matches!(e.kind(), io::ErrorKind::ResourceBusy)
    }
}

/// Retries an operation for about a second while the file is in use.
pub fn retry<T>(mut f: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut wait = 20;
    loop {
        match f() {
            Err(e) if in_use(&e) && wait <= 400 => {
                std::thread::sleep(Duration::from_millis(wait));
                wait *= 2;
            }
            r => return r,
        }
    }
}

pub fn rand_hex(bytes: usize) -> String {
    let mut v = vec![0u8; bytes];
    rand::fill(&mut v[..]);
    hex::encode(v)
}

#[cfg(unix)]
pub fn fsync_dir(dir: &Path) {
    if let Ok(f) = File::open(dir) {
        let _ = f.sync_all();
    }
}
#[cfg(not(unix))]
pub fn fsync_dir(_dir: &Path) {}

/// Writes a small file atomically: temporary file beside it, fsync, rename.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_with(path, bytes, false)
}

/// [`write_atomic`] for secrets: on Unix nobody else can read the file at any time. On Windows the
/// folder's permissions decide.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_with(path, bytes, true)
}

fn write_with(path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{}.{}.tmp", path.file_name().and_then(|n| n.to_str()).unwrap_or("f"), rand_hex(4)));
    {
        let mut new = fs::OpenOptions::new();
        new.write(true).create_new(true);
        #[cfg(unix)]
        if private {
            std::os::unix::fs::OpenOptionsExt::mode(&mut new, 0o600);
        }
        #[cfg(not(unix))]
        let _ = private;
        let mut f = new.open(&tmp)?;
        io::Write::write_all(&mut f, bytes)?;
        f.sync_all()?;
    }
    if let Err(e) = retry(|| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    fsync_dir(dir);
    Ok(())
}

/// Manifest, metadata after the read, and when the read began.
pub type Hashed = (Manifest, Metadata, i64);

/// Content id of a file, read in a stream. Fails with `file_changed` if it keeps changing.
/// Also returns when the read began: a state row may trust the file's size and mtime only relative
/// to that moment, never to when the hash was recorded.
pub fn hash_file(path: &Path) -> Result<Hashed> {
    for _ in 0..3 {
        let seen = now_ns();
        let f = File::open(path)?;
        let before = f.metadata()?;
        let m = chunk::split(BufReader::with_capacity(1 << 20, &f), |_, _| Ok(()))?;
        let after = fs::metadata(path)?;
        if m.size == before.len() && after.len() == before.len() && mtime_ns(&after) == mtime_ns(&before) {
            return Ok((m, after, seen));
        }
    }
    Err(AmbarError::new(Code::FileChanged, format!("{} kept changing while Ambar was reading it.", path.display()))
        .hint("Close the program that is writing it, then run the command again."))
}

fn problem(path: &str, code: Code, message: impl Into<String>) -> PathProblem {
    PathProblem { path: path.to_string(), code, message: message.into() }
}

pub fn io_problem(path: &str, e: &io::Error) -> PathProblem {
    if in_use(e) {
        problem(path, Code::FileInUse, "another program has the file open; close it and run the command again")
    } else {
        let e = AmbarError::from(io::Error::new(e.kind(), e.to_string()));
        problem(path, e.code, e.message)
    }
}

/// Creates the parent folders of `rel`, refusing to pass through a link or junction.
pub fn ensure_parents(root: &Path, rel: &str) -> Result<(), PathProblem> {
    let mut dir = root.to_path_buf();
    let segs: Vec<&str> = rel.split('/').collect();
    for seg in &segs[..segs.len() - 1] {
        dir.push(seg);
        match fs::symlink_metadata(&dir) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(problem(
                    rel,
                    Code::Invalid,
                    format!("{} is a link or junction; Ambar does not write through links", dir.display()),
                ));
            }
            Ok(m) if m.is_dir() => {}
            Ok(_) => return Err(problem(rel, Code::AlreadyExists, format!("{} is a file, but a folder is needed there", dir.display()))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if let Err(e) = fs::create_dir(&dir)
                    && !(e.kind() == io::ErrorKind::AlreadyExists && dir.is_dir())
                {
                    return Err(io_problem(rel, &e));
                }
            }
            Err(e) => return Err(io_problem(rel, &e)),
        }
    }
    Ok(())
}

/// No existing parent of `rel` is a link or junction.
pub fn parents_are_plain(root: &Path, rel: &str) -> bool {
    let mut dir = root.to_path_buf();
    let segs: Vec<&str> = rel.split('/').collect();
    for seg in &segs[..segs.len() - 1] {
        dir.push(seg);
        match fs::symlink_metadata(&dir) {
            Ok(m) if m.file_type().is_symlink() || !m.is_dir() => return false,
            Ok(_) => {}
            Err(_) => return true,
        }
    }
    true
}

/// Removes empty folders from the parent of `rel` upwards, stopping at the root.
pub fn prune_empty_parents(root: &Path, rel: &str) {
    let mut segs: Vec<&str> = rel.split('/').collect();
    segs.pop();
    while !segs.is_empty() {
        let dir = paths::to_disk(root, &segs.join("/"));
        if fs::remove_dir(&dir).is_err() {
            break;
        }
        segs.pop();
    }
}

/// What the caller believes is on disk at the destination right now.
#[derive(Debug, Clone)]
pub enum Expect {
    /// Nothing.
    Absent,
    /// A file with exactly this size and modification time (verified earlier against its id).
    Stat { size: u64, mtime_ns: i64 },
    /// Anything: the caller keeps the old bytes in the trash.
    Any,
}

const ASIDE: &str = "aside-";

fn aside_path(tmp: &Path, rel: &str) -> io::Result<PathBuf> {
    // The original path is in the name, or in a side file when too long, so that a killed process
    // can put the file back (see `recover`).
    let enc = hex::encode(rel.as_bytes());
    if enc.len() <= 180 {
        return Ok(tmp.join(format!("{ASIDE}{}-{enc}", rand_hex(4))));
    }
    let p = tmp.join(format!("{ASIDE}{}-", rand_hex(8)));
    let mut side = p.clone().into_os_string();
    side.push(".path");
    write_atomic(Path::new(&side), rel.as_bytes())?;
    Ok(p)
}

/// Puts `new` (a finished file in `tmp`, same volume) at `rel`, or removes `rel` if `new` is None.
/// Returns the old file, moved aside into `tmp`, for the caller to delete or trash; on failure the
/// destination is as it was. Replacing a file is not atomic for other programs: it is first moved
/// aside, which fails cleanly if the file is open without delete sharing (Windows).
pub fn put(root: &Path, tmp: &Path, rel: &str, new: Option<&Path>, expect: &Expect) -> Result<Option<PathBuf>, PathProblem> {
    put_in(root, tmp, rel, new, expect, None)
}

/// Folders already checked (plain, existing) during one batch of [`put_in`] calls.
#[derive(Default)]
pub struct Dirs(std::sync::Mutex<std::collections::HashSet<String>>);

/// [`put`], with a cache of checked folders for many files at once.
pub fn put_in(
    root: &Path,
    tmp: &Path,
    rel: &str,
    new: Option<&Path>,
    expect: &Expect,
    dirs: Option<&Dirs>,
) -> Result<Option<PathBuf>, PathProblem> {
    let dest = paths::to_disk(root, rel);
    let parent = rel.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
    // Exact spelling: on a case-sensitive disk `assets` may be another folder (or a link) than `Assets`.
    let known = dirs.is_some_and(|d| d.0.lock().unwrap().contains(parent));
    if new.is_some() {
        if !known {
            ensure_parents(root, rel)?;
            if let Some(d) = dirs {
                d.0.lock().unwrap().insert(parent.to_string());
            }
        }
        // Nothing there yet (the common case): every expectation holds, one move does it.
        if let Some(new) = new
            && rename_new(new, &dest).is_ok()
        {
            if let Some(p) = dest.parent() {
                fsync_dir(p);
            }
            return Ok(None);
        }
    } else if !known && !parents_are_plain(root, rel) {
        return Err(problem(rel, Code::Invalid, "a parent folder is a link or junction; Ambar does not write through links"));
    }
    let aside = match fs::symlink_metadata(&dest) {
        Ok(m) if m.file_type().is_symlink() => return Err(problem(rel, Code::Invalid, "it is a link; Ambar leaves links alone")),
        Ok(m) if m.is_dir() => return Err(problem(rel, Code::AlreadyExists, "a folder with this name is in the way")),
        Ok(_) => {
            let a = aside_path(tmp, rel).map_err(|e| io_problem(rel, &e))?;
            retry(|| fs::rename(&dest, &a)).map_err(|e| io_problem(rel, &e))?;
            Some(a)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(io_problem(rel, &e)),
    };
    let as_expected = match (expect, &aside) {
        (Expect::Any, _) | (Expect::Absent, None) => true,
        (Expect::Absent, Some(_)) => false,
        // Deleted in the meantime: nothing to lose.
        (_, None) => true,
        (Expect::Stat { size, mtime_ns: t }, Some(a)) => fs::metadata(a).map(|m| m.len() == *size && mtime_ns(&m) == *t).unwrap_or(false),
    };
    if !as_expected {
        let kept = put_back(tmp, rel, aside.as_deref(), &dest);
        return Err(problem(rel, Code::FileChanged, format!("it changed on disk while Ambar was working; run the command again{kept}")));
    }
    #[cfg(test)]
    hook::before_place(&dest);
    if let Some(new) = new
        && let Err(e) = retry(|| rename_new(new, &dest))
    {
        let kept = put_back(tmp, rel, aside.as_deref(), &dest);
        return Err(if e.kind() == io::ErrorKind::AlreadyExists {
            problem(rel, Code::FileChanged, format!("it was created again while Ambar was working; run the command again{kept}"))
        } else {
            io_problem(rel, &e)
        });
    }
    if let Some(parent) = dest.parent() {
        fsync_dir(parent);
    }
    Ok(aside)
}

/// Returns a file moved aside by [`put`] to its place. If something new is there already, the file
/// goes to the trash instead (never stays in the staging folder); the text says so.
fn put_back(tmp: &Path, rel: &str, aside: Option<&Path>, dest: &Path) -> String {
    let Some(a) = aside else { return String::new() };
    match rename_new(a, dest) {
        Ok(()) => {
            remove_side(a);
            String::new()
        }
        Err(_) => {
            let dot = tmp.parent().unwrap_or(tmp);
            let trash = crate::trash::Trash::new(dot);
            let mut b = trash.begin("kept");
            let r = b.put(rel, a);
            remove_side(a);
            match (r, b.finish()) {
                (Ok(()), Ok(Some(id))) => format!(" (the version that was there is in the trash: `ambar restore {id}`)"),
                // Left for the next recovery, which also trashes what it cannot put back.
                _ => String::new(),
            }
        }
    }
}

/// Moves a file within one volume without ever replacing: if `to` exists the error has kind
/// `AlreadyExists` and nothing moved.
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
        let wide = |p: &Path| -> Vec<u16> { verbatim(p).as_os_str().encode_wide().chain(Some(0)).collect() };
        let (f, t) = (wide(from), wide(to));
        // No MOVEFILE_REPLACE_EXISTING: fails if `to` exists. No write-through either: the content is
        // fsynced already and NTFS journals the rename itself.
        // SAFETY: both are valid NUL-terminated UTF-16 strings that outlive the call.
        let ok = unsafe { MoveFileExW(f.as_ptr(), t.as_ptr(), 0) };
        if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }
    #[cfg(not(windows))]
    {
        match fs::hard_link(from, to) {
            Ok(()) => {
                let _ = fs::remove_file(from);
                Ok(())
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(e),
            // No hard links here (e.g. FAT): check, then rename.
            Err(_) => {
                if fs::symlink_metadata(to).is_ok() {
                    return Err(io::Error::from(io::ErrorKind::AlreadyExists));
                }
                fs::rename(from, to)
            }
        }
    }
}

/// `\\?\` form of an absolute path, so that long paths work with raw Windows calls.
#[cfg(windows)]
pub(crate) fn verbatim(p: &Path) -> PathBuf {
    let s = p.as_os_str().to_string_lossy();
    if p.as_os_str().len() < 240 || s.starts_with(r"\\?\") || !p.is_absolute() {
        return p.to_path_buf();
    }
    let s = s.replace('/', "\\");
    match s.strip_prefix(r"\\") {
        Some(unc) => PathBuf::from(format!(r"\\?\UNC\{unc}")),
        None => PathBuf::from(format!(r"\\?\{s}")),
    }
}

#[cfg(test)]
pub mod hook {
    use std::cell::RefCell;
    use std::path::Path;

    type Hook = Option<Box<dyn Fn(&Path)>>;

    thread_local! {
        static BEFORE_PLACE: RefCell<Hook> = RefCell::new(None);
    }

    /// Runs `f` in [`super::put`] between moving the old file aside and moving the new one in.
    pub fn set(f: Hook) {
        BEFORE_PLACE.with(|h| *h.borrow_mut() = f);
    }

    pub(super) fn before_place(dest: &Path) {
        BEFORE_PLACE.with(|h| {
            if let Some(f) = &*h.borrow() {
                f(dest)
            }
        });
    }
}

fn remove_side(aside: &Path) {
    let mut side = aside.to_path_buf().into_os_string();
    side.push(".path");
    let _ = fs::remove_file(side);
}

/// Deletes a file returned by [`put`].
pub fn discard(aside: &Path) {
    let _ = set_writable(aside, true);
    let _ = fs::remove_file(aside);
    remove_side(aside);
}

/// After a crash: puts files that were moved aside back where they were, if that place is still free.
/// Returns those that could not go back, with their project path, for the caller to trash. Other
/// leftovers in `tmp` are deleted.
/// Subfolder of the staging folder for operations that run without the workspace lock.
pub const FREE: &str = "free";

pub fn recover(root: &Path, tmp: &Path) -> Vec<(String, PathBuf)> {
    let mut orphans = Vec::new();
    // Unlocked readers may be using the free folder right now: only clear what is old.
    if let Ok(rd) = fs::read_dir(tmp.join(FREE)) {
        for e in rd.flatten() {
            let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|a| a.as_secs() > 86_400);
            if old {
                let _ = fs::remove_file(e.path());
            }
        }
    }
    let Ok(rd) = fs::read_dir(tmp) else { return orphans };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let path = e.path();
        if name == FREE || name.ends_with(".path") {
            continue;
        }
        let Some(rest) = name.strip_prefix(ASIDE) else {
            let _ = fs::remove_file(&path);
            continue;
        };
        let enc = rest.split_once('-').map(|(_, e)| e).unwrap_or("");
        let rel = if enc.is_empty() {
            let mut side = path.clone().into_os_string();
            side.push(".path");
            fs::read_to_string(&side).ok()
        } else {
            hex::decode(enc).ok().and_then(|b| String::from_utf8(b).ok())
        };
        let rel = rel.and_then(|r| paths::normalize(&r).ok()).unwrap_or_else(|| format!("recovered/{name}"));
        let dest = paths::to_disk(root, &rel);
        if !dest.exists() && ensure_parents(root, &rel).is_ok() && fs::rename(&path, &dest).is_ok() {
            remove_side(&path);
            continue;
        }
        orphans.push((rel, path));
    }
    orphans
}

pub fn hostname() -> String {
    for var in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(h) = std::env::var(var)
            && !h.trim().is_empty()
        {
            return h.trim().to_string();
        }
    }
    fs::read_to_string("/etc/hostname").map(|s| s.trim().to_string()).ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "computer".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, b: &[u8]) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b).unwrap();
    }

    /// A checked folder does not vouch for another one that differs only in case (Linux: the
    /// two names can coexist there).
    #[cfg(target_os = "linux")]
    #[test]
    fn dir_cache_is_case_exact() {
        let d = tempfile::tempdir().unwrap();
        let (root, tmp, outside) = (d.path().join("w"), d.path().join("tmp"), d.path().join("outside"));
        fs::create_dir_all(root.join("Assets")).unwrap();
        fs::create_dir_all(&tmp).unwrap();
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("assets")).unwrap();
        let dirs = Dirs::default();
        let (n1, n2) = (tmp.join("n1"), tmp.join("n2"));
        write(&n1, b"1");
        write(&n2, b"2");
        put_in(&root, &tmp, "Assets/a.txt", Some(&n1), &Expect::Absent, Some(&dirs)).unwrap();
        let e = put_in(&root, &tmp, "assets/b.txt", Some(&n2), &Expect::Absent, Some(&dirs)).unwrap_err();
        assert_eq!(e.code, Code::Invalid);
        assert!(!outside.join("b.txt").exists());
    }

    #[test]
    fn rename_new_never_replaces() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        write(&a, b"a");
        write(&b, b"b");
        assert_eq!(rename_new(&a, &b).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!((fs::read(&a).unwrap(), fs::read(&b).unwrap()), (b"a".to_vec(), b"b".to_vec()));
        fs::remove_file(&b).unwrap();
        rename_new(&a, &b).unwrap();
        assert!(!a.exists());
        assert_eq!(fs::read(&b).unwrap(), b"a");
        // Long paths too.
        let long = d.path().join("l".repeat(120)).join("m".repeat(120)).join("file.bin");
        write(&long, b"x");
        assert_eq!(rename_new(&b, &long).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        rename_new(&long, &d.path().join("back")).unwrap();
        assert_eq!(fs::read(d.path().join("back")).unwrap(), b"x");
    }

    /// An editor re-creates the file between "move aside" and "move in": its file stays, ours is
    /// refused, and the version that was moved aside goes to the trash rather than staying in tmp.
    #[test]
    fn put_does_not_replace_a_recreated_file() {
        let d = tempfile::tempdir().unwrap();
        let (root, tmp) = (d.path().join("w"), d.path().join("tmp"));
        fs::create_dir_all(&tmp).unwrap();
        write(&root.join("Maps/Main.umap"), b"synced");
        let new = tmp.join("n1");
        write(&new, b"downloaded");
        hook::set(Some(Box::new(|dest: &Path| fs::write(dest, b"editor saved").unwrap())));
        let e = put(&root, &tmp, "Maps/Main.umap", Some(&new), &Expect::Any).unwrap_err();
        hook::set(None);
        assert_eq!(e.code, Code::FileChanged);
        assert!(e.message.contains("ambar restore"), "{}", e.message);
        assert_eq!(fs::read(root.join("Maps/Main.umap")).unwrap(), b"editor saved");
        // Ours is left to the caller, untouched.
        assert_eq!(fs::read(&new).unwrap(), b"downloaded");
        let staged: Vec<_> = fs::read_dir(&tmp).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(staged, vec![std::ffi::OsString::from("n1")]);
        let entries = crate::trash::Trash::new(d.path()).list().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].files, vec!["Maps/Main.umap"]);
        assert_eq!(entries[0].op, "kept");
    }

    #[test]
    fn put_replaces_checks_and_recovers() {
        let d = tempfile::tempdir().unwrap();
        let (root, tmp) = (d.path().join("w"), d.path().join("tmp"));
        fs::create_dir_all(&tmp).unwrap();
        write(&root.join("a/b.txt"), b"old");
        let m = fs::metadata(root.join("a/b.txt")).unwrap();
        let new = tmp.join("n1");
        write(&new, b"new");
        // Wrong expectation: the destination is untouched and the new file stays where it was.
        let e = put(&root, &tmp, "a/b.txt", Some(&new), &Expect::Absent).unwrap_err();
        assert_eq!(e.code, Code::FileChanged);
        assert_eq!(fs::read(root.join("a/b.txt")).unwrap(), b"old");
        let e = put(&root, &tmp, "a/b.txt", Some(&new), &Expect::Stat { size: 3, mtime_ns: mtime_ns(&m) + 1 }).unwrap_err();
        assert_eq!(e.code, Code::FileChanged);
        let old = put(&root, &tmp, "a/b.txt", Some(&new), &Expect::Stat { size: 3, mtime_ns: mtime_ns(&m) }).unwrap().unwrap();
        assert_eq!(fs::read(&old).unwrap(), b"old");
        assert_eq!(fs::read(root.join("a/b.txt")).unwrap(), b"new");
        discard(&old);
        // A crash after moving aside: recovery puts it back.
        let aside = put(&root, &tmp, "a/b.txt", None, &Expect::Any).unwrap().unwrap();
        assert!(!root.join("a/b.txt").exists());
        assert!(recover(&root, &tmp).is_empty());
        assert_eq!(fs::read(root.join("a/b.txt")).unwrap(), b"new");
        assert!(!aside.exists());
        // Long names use a side file.
        let long = format!("{}/x.txt", "d".repeat(200));
        write(&paths::to_disk(&root, &long), b"long");
        put(&root, &tmp, &long, None, &Expect::Any).unwrap().unwrap();
        write(&paths::to_disk(&root, &long), b"in the way");
        let orphans = recover(&root, &tmp);
        assert_eq!(orphans.len(), 1);
        assert_eq!(orphans[0].0, long);
        assert_eq!(fs::read(&orphans[0].1).unwrap(), b"long");
    }

    #[test]
    fn readonly_round_trip() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("f");
        fs::write(&f, b"x").unwrap();
        set_writable(&f, false).unwrap();
        assert!(is_readonly(&fs::metadata(&f).unwrap()));
        assert!(fs::OpenOptions::new().write(true).open(&f).is_err());
        set_writable(&f, true).unwrap();
        assert!(!is_readonly(&fs::metadata(&f).unwrap()));
        fs::write(&f, b"y").unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn refuses_to_write_through_links() {
        let d = tempfile::tempdir().unwrap();
        let (root, tmp, outside) = (d.path().join("w"), d.path().join("tmp"), d.path().join("outside"));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&tmp).unwrap();
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        let new = tmp.join("n");
        fs::write(&new, b"x").unwrap();
        assert!(put(&root, &tmp, "link/f", Some(&new), &Expect::Absent).is_err());
        assert!(!outside.join("f").exists());
    }

    #[cfg(windows)]
    #[test]
    fn refuses_to_write_through_junctions() {
        let d = tempfile::tempdir().unwrap();
        let (root, tmp, outside) = (d.path().join("w"), d.path().join("tmp"), d.path().join("outside"));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&tmp).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let ok = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(root.join("link"))
            .arg(&outside)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !ok {
            return;
        }
        let new = tmp.join("n");
        fs::write(&new, b"x").unwrap();
        assert!(put(&root, &tmp, "link/f", Some(&new), &Expect::Absent).is_err());
        assert!(!outside.join("f").exists());
    }
}
