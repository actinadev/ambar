//! Walking the workspace and selecting paths.
//!
//! The walk honours `.ambarignore` at every level (gitignore syntax) plus the built-in ignores
//! (`.ambar/`, `.git/`, nested workspaces). It never follows links or junctions; it reports them.

use crate::fsx;
use ambar_core::model::*;
use ambar_core::paths;
use globset::{GlobBuilder, GlobMatcher};
use ignore::gitignore::Gitignore;
use ignore::{WalkBuilder, WalkState};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const IGNORE_FILE: &str = ".ambarignore";

#[derive(Debug, Clone)]
pub struct Disk {
    pub path: String,
    pub size: u64,
    pub mtime_ns: i64,
    pub readonly: bool,
}

impl Disk {
    pub fn of(path: String, m: &fs::Metadata) -> Disk {
        Disk { path, size: m.len(), mtime_ns: fsx::mtime_ns(m), readonly: fsx::is_readonly(m) }
    }
}

#[derive(Default)]
pub struct Walked {
    /// By path key.
    pub files: HashMap<String, Disk>,
    pub notes: Vec<String>,
}

fn builtin_skip_dir(name: &str) -> bool {
    name.eq_ignore_ascii_case(".ambar") || name.eq_ignore_ascii_case(".git")
}

/// Project path of a walked file, or a note why it cannot be one.
fn project_path(root: &Path, p: &Path) -> std::result::Result<String, String> {
    let rel = p.strip_prefix(root).map_err(|_| format!("{} is outside the workspace", p.display()))?;
    let mut segs = Vec::new();
    for c in rel.components() {
        match c.as_os_str().to_str() {
            Some(s) => segs.push(s),
            None => return Err(format!("{} is skipped: its name is not valid Unicode", p.display())),
        }
    }
    let raw = segs.join("/");
    let norm = paths::normalize(&raw).map_err(|e| format!("{raw} is skipped: {}", e.message))?;
    if norm != raw && !cfg!(target_os = "macos") {
        return Err(format!("{raw} is skipped: its name is not in Unicode NFC form; rename it"));
    }
    Ok(norm)
}

/// Walks the workspace, or only below `scope` (project paths of folders; empty string = everything).
pub fn walk(root: &Path, scope: &[String]) -> Walked {
    let scope_keys: Vec<String> = scope.iter().map(|s| paths::key(s)).collect();
    let all = scope_keys.iter().any(|s| s.is_empty());
    let root_buf = root.to_path_buf();
    let mut b = WalkBuilder::new(root);
    b.standard_filters(false)
        .hidden(false)
        .parents(false)
        .follow_links(false)
        .add_custom_ignore_filename(IGNORE_FILE)
        .ignore_case_insensitive(cfg!(any(windows, target_os = "macos")));
    {
        let root = root_buf.clone();
        let scope_keys = scope_keys.clone();
        b.filter_entry(move |e| {
            if e.depth() == 0 {
                return true;
            }
            let is_dir = e.file_type().is_some_and(|t| t.is_dir());
            if is_dir {
                let name = e.file_name().to_string_lossy();
                if builtin_skip_dir(&name) || e.path().join(".ambar").is_dir() {
                    return false;
                }
            }
            if all {
                return true;
            }
            let Ok(rel) = project_path(&root, e.path()) else { return true };
            let k = paths::key(&rel);
            // Inside a scope folder, or a folder on the way to one.
            scope_keys.iter().any(|s| k == *s || k.starts_with(&format!("{s}/")) || (is_dir && s.starts_with(&format!("{k}/"))))
        });
    }
    let out = Mutex::new(Walked::default());
    b.build_parallel().run(|| {
        let root = &root_buf;
        let out = &out;
        Box::new(move |res| {
            let e = match res {
                Ok(e) => e,
                Err(err) => {
                    out.lock().unwrap().notes.push(format!("could not read part of the workspace: {err}"));
                    return WalkState::Continue;
                }
            };
            let Some(ft) = e.file_type() else { return WalkState::Continue };
            if ft.is_dir() {
                return WalkState::Continue;
            }
            let rel = match project_path(root, e.path()) {
                Ok(r) => r,
                Err(note) => {
                    out.lock().unwrap().notes.push(note);
                    return WalkState::Continue;
                }
            };
            if ft.is_symlink() {
                out.lock().unwrap().notes.push(format!("{rel} is a link; Ambar neither follows nor stores links"));
                return WalkState::Continue;
            }
            if !ft.is_file() {
                return WalkState::Continue;
            }
            match e.metadata() {
                Ok(m) => {
                    let key = paths::key(&rel);
                    let mut o = out.lock().unwrap();
                    if let Some(prev) = o.files.get(&key) {
                        let note = format!("{rel} and {} differ only in case; only one of them can be in the project", prev.path);
                        o.notes.push(note);
                    } else {
                        o.files.insert(key, Disk::of(rel, &m));
                    }
                }
                Err(err) => out.lock().unwrap().notes.push(format!("{rel}: {err}")),
            }
            WalkState::Continue
        })
    });
    let mut w = out.into_inner().unwrap();
    w.notes.sort();
    w.notes.dedup();
    w
}

/// Stats one project path without walking. None: not a plain file (missing, folder, link, or behind a link).
pub fn stat(root: &Path, path: &str) -> Option<Disk> {
    if !fsx::parents_are_plain(root, path) {
        return None;
    }
    let full = paths::to_disk(root, path);
    let m = fs::symlink_metadata(&full).ok()?;
    if !m.is_file() {
        return None;
    }
    Some(Disk::of(real_case(&full, path), &m))
}

/// `path` with its file name spelled as on disk: on a case-insensitive disk `foo.txt` may find
/// `Foo.txt`, and a case-only rename must show as one.
fn real_case(full: &Path, path: &str) -> String {
    let (dir, name) = path.rsplit_once('/').map(|(d, n)| (Some(d), n)).unwrap_or((None, path));
    let join = |real: String| match dir {
        Some(d) => format!("{d}/{real}"),
        None => real,
    };
    #[cfg(windows)]
    {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Storage::FileSystem::{FindClose, FindFirstFileW, WIN32_FIND_DATAW};
        let wide: Vec<u16> = fsx::verbatim(full).as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: `wide` is NUL-terminated and outlives the call; `data` is plain old data.
        unsafe {
            let mut data: WIN32_FIND_DATAW = std::mem::zeroed();
            let h = FindFirstFileW(wide.as_ptr(), &mut data);
            if h != INVALID_HANDLE_VALUE {
                FindClose(h);
                let len = data.cFileName.iter().position(|&c| c == 0).unwrap_or(data.cFileName.len());
                if let Ok(real) = std::ffi::OsString::from_wide(&data.cFileName[..len]).into_string()
                    && real != name
                    && paths::key(&real) == paths::key(name)
                {
                    return join(real);
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(parent) = full.parent()
        && let Ok(rd) = fs::read_dir(parent)
    {
        for e in rd.flatten() {
            if let Ok(real) = e.file_name().into_string()
                && real != name
                && paths::key(&real) == paths::key(name)
            {
                return join(real);
            }
        }
    }
    let _ = (full, name, &join);
    path.to_string()
}

/// Answers "would the walk ignore this path?" for single paths, without walking.
pub struct IgnoreCheck {
    root: PathBuf,
    cache: HashMap<String, Option<Gitignore>>,
}

impl IgnoreCheck {
    pub fn new(root: &Path) -> Self {
        IgnoreCheck { root: root.to_path_buf(), cache: HashMap::new() }
    }

    fn matcher(&mut self, dir: &str) -> Option<&Gitignore> {
        let root = &self.root;
        self.cache
            .entry(dir.to_string())
            .or_insert_with(|| {
                let d = if dir.is_empty() { root.clone() } else { paths::to_disk(root, dir) };
                let f = d.join(IGNORE_FILE);
                if !f.is_file() {
                    return None;
                }
                let mut b = ignore::gitignore::GitignoreBuilder::new(&d);
                let _ = b.case_insensitive(cfg!(any(windows, target_os = "macos")));
                b.add(&f);
                b.build().ok()
            })
            .as_ref()
    }

    pub fn ignored(&mut self, path: &str) -> bool {
        let segs: Vec<&str> = path.split('/').collect();
        for i in 0..segs.len() - 1 {
            if builtin_skip_dir(segs[i]) || paths::to_disk(&self.root, &segs[..=i].join("/")).join(".ambar").is_dir() {
                return true;
            }
        }
        // The deepest ignore file that has an opinion wins.
        let full = paths::to_disk(&self.root, path);
        for depth in (0..segs.len()).rev() {
            let dir = segs[..depth].join("/");
            let Some(m) = self.matcher(&dir) else { continue };
            let r = m.matched_path_or_any_parents(&full, false);
            if r.is_ignore() {
                return true;
            }
            if r.is_whitelist() {
                return false;
            }
        }
        false
    }
}

/// One path argument, resolved.
#[derive(Debug, Clone)]
enum Pat {
    All,
    Exact { arg: String, key: String, path: String },
    Dir { arg: String, key: String },
    Glob { arg: String, base: String, matcher: GlobMatcher, name_only: bool },
}

/// The paths an operation applies to.
#[derive(Debug, Clone)]
pub struct Selection {
    pats: Vec<Pat>,
    /// Keys of the exact paths, for O(1) matching of many paths.
    exact: HashSet<String>,
    /// The patterns that are not exact paths.
    rest: Vec<Pat>,
}

fn is_glob(s: &str) -> bool {
    s.contains(['*', '?', '[', '{'])
}

impl Selection {
    fn new(pats: Vec<Pat>) -> Selection {
        let exact = pats.iter().filter_map(|p| if let Pat::Exact { key, .. } = p { Some(key.clone()) } else { None }).collect();
        let rest = pats.iter().filter(|p| !matches!(p, Pat::Exact { .. })).cloned().collect();
        Selection { pats, exact, rest }
    }

    pub fn all() -> Selection {
        Selection::new(vec![Pat::All])
    }

    pub fn is_all(&self) -> bool {
        self.pats.iter().any(|p| matches!(p, Pat::All))
    }

    /// Exact project paths, already normalised.
    pub fn exact(paths_: &[String]) -> Selection {
        Selection::new(paths_.iter().map(|p| Pat::Exact { arg: p.clone(), key: paths::key(p), path: p.clone() }).collect())
    }

    /// Parses arguments: paths relative to the root or absolute inside it, folders, globs. An empty
    /// list means everything. `tracked` tells which folders exist only in the state.
    pub fn parse(root: &Path, args: &[String], tracked_dir: impl Fn(&str) -> bool) -> Result<Selection> {
        if args.is_empty() {
            return Ok(Selection::all());
        }
        let mut pats = Vec::new();
        for arg in args {
            let a = arg.trim();
            if a.is_empty() {
                continue;
            }
            let p = Path::new(a);
            let rel = if p.is_absolute() || (cfg!(windows) && a.starts_with('\\')) {
                if lexically_same(p, root) {
                    pats.push(Pat::All);
                    continue;
                }
                paths::from_disk(root, p).map_err(|e| e.hint("Give paths inside the workspace, relative to its root."))?
            } else {
                let mut s = if cfg!(windows) { a.replace('\\', "/") } else { a.to_string() };
                while let Some(rest) = s.strip_prefix("./") {
                    s = rest.to_string();
                }
                let s = s.trim_end_matches('/').to_string();
                if s.is_empty() || s == "." {
                    pats.push(Pat::All);
                    continue;
                }
                if is_glob(&s) {
                    let lower = paths::key(&s);
                    let name_only = !lower.contains('/');
                    let g = GlobBuilder::new(&lower)
                        .literal_separator(!name_only)
                        .backslash_escape(false)
                        .build()
                        .map_err(|e| AmbarError::invalid(format!("Bad pattern {s:?}: {e}")))?;
                    let base: Vec<&str> = lower.split('/').take_while(|seg| !is_glob(seg)).collect();
                    let base = if name_only { String::new() } else { base.join("/") };
                    pats.push(Pat::Glob { arg: arg.clone(), base, matcher: g.compile_matcher(), name_only });
                    continue;
                }
                paths::normalize(&s).map_err(|e| e.hint("Give paths relative to the workspace root, with / or \\ between folders."))?
            };
            let key = paths::key(&rel);
            if paths::to_disk(root, &rel).is_dir() || tracked_dir(&key) {
                pats.push(Pat::Dir { arg: arg.clone(), key });
            } else {
                pats.push(Pat::Exact { arg: arg.clone(), key, path: rel });
            }
        }
        if pats.is_empty() {
            return Err(AmbarError::invalid("No usable path was given."));
        }
        Ok(Selection::new(pats))
    }

    pub fn matches(&self, key: &str) -> bool {
        self.exact.contains(key) || self.rest.iter().any(|p| pat_matches(p, key))
    }

    /// Folders to walk (empty string: everything). Exact paths need no walk.
    pub fn walk_scope(&self) -> Vec<String> {
        let mut v = Vec::new();
        for p in &self.pats {
            match p {
                Pat::All => return vec![String::new()],
                Pat::Dir { key, .. } => v.push(key.clone()),
                Pat::Glob { base, .. } => v.push(base.clone()),
                Pat::Exact { .. } => {}
            }
        }
        if v.iter().any(|s| s.is_empty()) {
            return vec![String::new()];
        }
        v
    }

    /// Keys of exact paths, to be checked one by one.
    #[cfg(test)]
    pub fn exact_keys(&self) -> Vec<String> {
        self.exact_paths().into_iter().map(|(k, _)| k).collect()
    }

    /// (key, path) of exact paths.
    pub fn exact_paths(&self) -> Vec<(String, String)> {
        self.pats
            .iter()
            .filter_map(|p| if let Pat::Exact { key, path, .. } = p { Some((key.clone(), path.clone())) } else { None })
            .collect()
    }

    /// The arguments that match none of `universe`.
    pub fn unmatched<'a>(&self, universe: impl Iterator<Item = &'a str> + Clone) -> Vec<String> {
        self.pats
            .iter()
            .filter(|p| !matches!(p, Pat::All))
            .filter(|p| !universe.clone().any(|k| pat_matches(p, k)))
            .map(|p| match p {
                Pat::Exact { arg, .. } | Pat::Dir { arg, .. } | Pat::Glob { arg, .. } => arg.clone(),
                Pat::All => String::new(),
            })
            .collect()
    }
}

fn pat_matches(p: &Pat, key: &str) -> bool {
    match p {
        Pat::All => true,
        Pat::Exact { key: k, .. } => k == key,
        Pat::Dir { key: k, .. } => k.is_empty() || (key.len() > k.len() && key.starts_with(k.as_str()) && key.as_bytes()[k.len()] == b'/'),
        Pat::Glob { matcher, name_only, .. } => {
            if *name_only {
                matcher.is_match(key.rsplit('/').next().unwrap_or(key)) || matcher.is_match(key)
            } else {
                matcher.is_match(key)
            }
        }
    }
}

fn lexically_same(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let s = p.to_string_lossy().replace('\\', "/");
        let s = s.trim_start_matches("//?/").trim_end_matches('/').to_string();
        if cfg!(windows) { s.to_lowercase() } else { s }
    };
    norm(a) == norm(b)
}

pub fn not_found(args: Vec<String>) -> AmbarError {
    let paths_: Vec<PathProblem> =
        args.iter().map(|a| PathProblem { path: a.clone(), code: Code::NotFound, message: "matches no file".into() }).collect();
    AmbarError::new(Code::NotFound, format!("Nothing matches {}.", args.iter().map(|a| format!("{a:?}")).collect::<Vec<_>>().join(", ")))
        .hint("Paths are relative to the workspace root; check the spelling, or run `ambar status` to see what is there.")
        .paths(paths_)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, rel: &str, b: &[u8]) {
        let p = paths::to_disk(root, rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b).unwrap();
    }

    #[test]
    fn walk_honours_ignores_and_builtins() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        write(r, ".ambar/state.db", b"x");
        write(r, ".git/HEAD", b"x");
        write(r, ".ambarignore", b"Saved/\n*.tmp\n");
        write(r, "Content/Maps/Ana Harita.umap", b"map");
        write(r, "Content/Şehir/ağaç.png", b"png");
        write(r, "Saved/Logs/a.log", b"log");
        write(r, "Content/x.tmp", b"t");
        write(r, "Content/.ambarignore", b"*.bak\n!keep.tmp\n");
        write(r, "Content/old.bak", b"b");
        write(r, "Content/keep.tmp", b"k");
        write(r, "Nested/.ambar/workspace.json", b"{}");
        write(r, "Nested/inner.txt", b"i");
        write(r, "Plugins/Thing/.git/config", b"c");
        write(r, "Plugins/Thing/a.cpp", b"c");
        let w = walk(r, &[String::new()]);
        let mut got: Vec<String> = w.files.values().map(|d| d.path.clone()).collect();
        got.sort();
        assert_eq!(
            got,
            vec![
                ".ambarignore",
                "Content/.ambarignore",
                "Content/Maps/Ana Harita.umap",
                "Content/keep.tmp",
                "Content/Şehir/ağaç.png",
                "Plugins/Thing/a.cpp"
            ]
        );
        let mut ig = IgnoreCheck::new(r);
        assert!(ig.ignored("Saved/Logs/a.log"));
        assert!(ig.ignored("Content/x.tmp"));
        assert!(!ig.ignored("Content/keep.tmp"));
        assert!(ig.ignored("Content/old.bak"));
        assert!(!ig.ignored("Content/Maps/Ana Harita.umap"));
        assert!(ig.ignored("Nested/inner.txt"));
        // Scoped walks only see their folder.
        let w = walk(r, &["content/maps".to_string()]);
        assert_eq!(w.files.len(), 1);
    }

    #[test]
    fn selections() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        write(r, "Content/A.uasset", b"");
        // Where the disk tells `content` from `Content`, a folder is found by its real name only.
        let folder = if cfg!(target_os = "linux") { "Content" } else { "content" };
        let sel = Selection::parse(r, &[folder.into(), "*.PNG".into(), "Docs/**/*.md".into(), "x/y.txt".into()], |_| false).unwrap();
        assert!(sel.matches("content/a.uasset"));
        assert!(sel.matches("art/deep/b.png"));
        assert!(sel.matches("docs/a/b/c.md"));
        assert!(!sel.matches("docs.md"));
        assert!(sel.matches("x/y.txt") && !sel.matches("x/y.txt2"));
        assert!(!sel.matches("contentx/a"));
        assert_eq!(sel.unmatched(["content/a.uasset", "b.png"].into_iter()), vec!["Docs/**/*.md".to_string(), "x/y.txt".into()]);
        let abs = r.join("Content").join("A.uasset");
        let sel = Selection::parse(r, &[abs.to_string_lossy().into_owned()], |_| false).unwrap();
        assert_eq!(sel.exact_keys(), vec!["content/a.uasset".to_string()]);
        assert!(Selection::parse(r, &["../escape".into()], |_| false).is_err());
        assert!(Selection::parse(r, &[".".into()], |_| false).unwrap().is_all());
        #[cfg(windows)]
        assert!(Selection::parse(r, &["Content\\A.uasset".into()], |_| false).unwrap().matches("content/a.uasset"));
    }
}
