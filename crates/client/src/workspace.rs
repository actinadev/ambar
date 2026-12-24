//! A folder attached to a project. One method per workspace op of DESIGN.md §8; sync, submit and the
//! operations that write files live in `sync.rs` and `submit.rs`.

use crate::config::{self, ServerConfig};
use crate::fsx;
use crate::merge;
use crate::remote::Remote;
use crate::scan::{self, Disk, IgnoreCheck, Selection};
use crate::state::{ConflictRow, HashRow, Row, State, WsMeta};
use crate::trash::Trash;
use crate::{Ctx, Home, KnownWorkspace};
use ambar_core::model::*;
use ambar_core::paths;
use ambar_core::rules::{self, LockRules};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

pub struct Workspace {
    pub(crate) root: PathBuf,
    pub(crate) dot: PathBuf,
    pub(crate) tmp: PathBuf,
    pub(crate) meta: WsMeta,
    pub(crate) home: Home,
    pub(crate) ctx: Ctx,
    pub(crate) server: Option<ServerConfig>,
    pub(crate) trash_dir: Trash,
    state: Mutex<State>,
    remote: OnceLock<Remote>,
    rules: Mutex<Option<(Vec<String>, Arc<LockRules>)>>,
}

/// Held while a mutating operation runs: `.ambar/lock`.
pub(crate) struct WsLock {
    _file: File,
}

/// One tracked or local path, compared with the state.
#[derive(Debug, Clone)]
pub(crate) struct Entry {
    pub key: String,
    /// On disk if present, else as tracked.
    pub path: String,
    pub row: Option<Row>,
    pub disk: Option<Disk>,
    pub state: FileState,
    /// The local content, when it was hashed (or the row's, when clean and asked for).
    pub manifest: Option<Manifest>,
    pub moved_from: Option<String>,
    /// The deleted side of a move: reported once, on the added side.
    pub moved_to: Option<String>,
    pub conflict: Option<ConflictRow>,
    /// When the content in `manifest` (or the clean row) was last confirmed: taken before the read.
    pub seen_ns: i64,
    /// The file could not be read; its state is unknown (shown as modified).
    pub read_error: Option<PathProblem>,
}

impl Entry {
    pub fn changed(&self) -> bool {
        self.state != FileState::Unchanged
    }
    /// The content id of what is on disk, if known.
    pub fn local_id(&self) -> Option<&str> {
        match (&self.disk, self.state, &self.row, &self.manifest) {
            (None, ..) => None,
            (_, _, _, Some(m)) => Some(&m.file_id),
            (Some(_), FileState::Unchanged, Some(r), None) => Some(&r.file_id),
            _ => None,
        }
    }
}

#[derive(Default, Clone, Copy)]
pub(crate) struct ScanOpts {
    /// Hash every file that differs from its row or has none (submit, shelve, sync).
    pub manifests: bool,
    /// Exact paths count even when ignored (sync must see what it would overwrite).
    pub ignored_too: bool,
}

pub(crate) struct ScanResult {
    pub entries: Vec<Entry>,
    pub notes: Vec<String>,
}

pub(crate) fn need_paths(op: &str, args: &[String]) -> Result<()> {
    if args.iter().all(|a| a.trim().is_empty()) {
        return Err(AmbarError::invalid(format!("{op} needs at least one path."))
            .hint(format!("Name the files or folders, e.g. `ambar {op} Content/Maps/Main.umap`; use `.` for the whole workspace.")));
    }
    Ok(())
}

fn not_a_workspace(from: &Path) -> AmbarError {
    AmbarError::new(Code::NotAWorkspace, format!("{} is not inside an Ambar workspace.", from.display()))
        .hint("Run `ambar clone <project> <folder>` to get a project, or `ambar create` in your project folder to share it.")
}

/// The folder holding `.ambar/workspace.json`, searching upwards.
pub(crate) fn find_root(from: &Path) -> Option<PathBuf> {
    let mut cur = Some(from);
    while let Some(d) = cur {
        if d.join(".ambar").join("workspace.json").is_file() {
            return Some(d.to_path_buf());
        }
        cur = d.parent();
    }
    None
}

fn absolute(p: &Path) -> Result<PathBuf> {
    let a = std::path::absolute(p).map_err(|e| AmbarError::invalid(format!("{}: {e}", p.display())))?;
    let s = a.to_string_lossy();
    Ok(match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => a,
    })
}

impl Workspace {
    /// Searches upwards from `from` for `.ambar/`.
    pub fn open(from: &Path, ctx: Ctx) -> Result<Self> {
        Self::open_in(&Home::default(), from, ctx)
    }

    pub fn open_in(home: &Home, from: &Path, ctx: Ctx) -> Result<Self> {
        let from = absolute(from)?;
        let root = find_root(&from).ok_or_else(|| not_a_workspace(&from))?;
        let dot = root.join(".ambar");
        let meta: WsMeta = serde_json::from_slice(&fs::read(dot.join("workspace.json"))?)
            .map_err(|e| AmbarError::new(Code::Corrupt, format!("{} is damaged: {e}", dot.join("workspace.json").display())))?;
        let tmp = dot.join("tmp");
        fs::create_dir_all(&tmp)?;
        let state = State::open(&dot.join("state.db"))?;
        let server = config::find_id(home, &meta.server_id).ok();
        Ok(Workspace {
            trash_dir: Trash::new(&dot),
            root,
            dot,
            tmp,
            meta,
            home: home.clone(),
            ctx,
            server,
            state: Mutex::new(state),
            remote: OnceLock::new(),
            rules: Mutex::new(None),
        })
    }

    fn init(home: &Home, dir: &Path, sc: &ServerConfig, project: &ProjectInfo) -> Result<()> {
        let dot = dir.join(".ambar");
        fs::create_dir_all(dot.join("tmp"))?;
        fs::create_dir_all(dot.join("trash"))?;
        fsx::hide(&dot);
        let meta = WsMeta {
            id: fsx::rand_hex(16),
            server_id: sc.entry.server_id.clone(),
            project_id: project.id,
            project: project.name.clone(),
            created: fsx::now_secs(),
        };
        let st = State::open(&dot.join("state.db"))?;
        st.set_project(project)?;
        st.set_synced_to(0)?;
        drop(st);
        // Last: its presence is what makes the folder a workspace.
        fsx::write_atomic(&dot.join("workspace.json"), &serde_json::to_vec_pretty(&meta).map_err(AmbarError::internal)?)?;
        config::register_workspace(
            home,
            KnownWorkspace {
                root: dir.to_string_lossy().into_owned(),
                project: project.name.clone(),
                server_id: sc.entry.server_id.clone(),
            },
        );
        Ok(())
    }

    fn check_free(dir: &Path) -> Result<()> {
        if let Some(r) = find_root(dir) {
            return Err(AmbarError::new(
                Code::AlreadyExists,
                format!("{} is already inside the workspace {}.", dir.display(), r.display()),
            )
            .hint("Workspaces cannot be nested. Choose a folder outside it."));
        }
        Ok(())
    }

    /// Attaches `dir` to a new project. Nothing is submitted: every file shows as added.
    pub fn create(dir: &Path, name: Option<&str>, engine: Option<Engine>, server: Option<&str>, ctx: Ctx) -> Result<Self> {
        Self::create_in(&Home::default(), dir, name, engine, server, ctx)
    }

    pub fn create_in(home: &Home, dir: &Path, name: Option<&str>, engine: Option<Engine>, server: Option<&str>, ctx: Ctx) -> Result<Self> {
        let dir = absolute(dir)?;
        Self::check_free(&dir)?;
        fs::create_dir_all(&dir)?;
        let (found, sub) = rules::find_engine(&dir);
        let engine = engine.unwrap_or(found);
        let name = match name.map(str::trim).filter(|n| !n.is_empty()) {
            Some(n) => n.to_string(),
            None => dir.file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty()).unwrap_or_else(|| "project".into()),
        };
        let sc = config::find(home, server)?;
        let remote = sc.remote(home)?;
        let project = remote
            .create_project(&CreateProject { name: name.clone(), engine, lock_patterns: rules::lock_patterns(engine) })
            .map_err(|e| match e.code {
                Code::AlreadyExists => AmbarError::new(Code::AlreadyExists, format!("A project called {name:?} already exists on {}.", sc.entry.name))
                    .hint(format!(
                        "To work on it, run `ambar clone \"{name}\" <folder>` (the folder may already hold your files); to start a separate project, run `ambar create --name <other name>`."
                    )),
                _ => e,
            })?;
        let ignore = dir.join(scan::IGNORE_FILE);
        if !ignore.exists() {
            fsx::write_atomic(&ignore, rules::ignore_file(engine).as_bytes())?;
        }
        // Some ignore lines are anchored to the game project's own folder.
        if engine == found && !sub.is_empty() {
            Self::write_ignores(&dir.join(&sub), engine)?;
        }
        Self::init(home, &dir, &sc, &project)?;
        Self::open_in(home, &dir, ctx)
    }

    /// Makes sure `dir/.ambarignore` has the lines of `engine`; the user's own lines stay.
    fn write_ignores(dir: &Path, engine: Engine) -> Result<()> {
        let file = dir.join(scan::IGNORE_FILE);
        let new = match fs::read_to_string(&file) {
            Ok(text) => rules::add_ignores(&text, engine),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(rules::ignore_file(engine)),
            Err(e) => return Err(e.into()),
        };
        if let Some(text) = new {
            fsx::write_atomic(&file, text.as_bytes())?;
        }
        Ok(())
    }

    /// Adds the lock and ignore rules of a game engine to a project that was created without them.
    pub fn set_engine(&self, engine: Engine) -> Result<ProjectInfo> {
        let p = self.refresh_project()?;
        let mut pats = p.lock_patterns;
        for x in rules::lock_patterns(engine) {
            if !pats.contains(&x) {
                pats.push(x);
            }
        }
        let _l = self.lock()?;
        let p =
            self.remote()?.update_project(self.pid(), &UpdateProject { name: None, engine: Some(engine), lock_patterns: Some(pats) })?;
        self.set_project(&p)?;
        let (found, sub) = rules::find_engine(&self.root);
        let dir = if found == engine && !sub.is_empty() { self.root.join(sub) } else { self.root.clone() };
        Self::write_ignores(&dir, engine)?;
        Ok(p)
    }

    /// `project`: name or id. `dir` may already hold files: identical ones are adopted, others are
    /// treated like any untracked file that meets an upstream one.
    pub fn clone_project(project: &str, dir: &Path, server: Option<&str>, ctx: Ctx) -> Result<(Self, SyncReport)> {
        Self::clone_in(&Home::default(), project, dir, server, ctx)
    }

    pub fn clone_in(home: &Home, project: &str, dir: &Path, server: Option<&str>, ctx: Ctx) -> Result<(Self, SyncReport)> {
        let dir = absolute(dir)?;
        Self::check_free(&dir)?;
        let sc = config::find(home, server)?;
        let remote = sc.remote(home)?;
        let p = remote.project(project)?;
        fs::create_dir_all(&dir)?;
        Self::init(home, &dir, &sc, &p)?;
        let ws = Self::open_in(home, &dir, ctx)?;
        ws.ctx.progress.update("clone", 0, p.files);
        let report = ws.sync(&[], None)?;
        ws.ctx.progress.update("clone", report.updated, report.updated);
        Ok((ws, report))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn st(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn remote(&self) -> Result<&Remote> {
        if let Some(r) = self.remote.get() {
            return Ok(r);
        }
        let sc = self.server.as_ref().ok_or_else(|| {
            AmbarError::new(Code::NotFound, "This workspace belongs to a server this computer has not joined (or has left).")
                .hint("Ask the server's admin for an invite and run `ambar join <link>`.")
        })?;
        let r = sc.remote(&self.home)?;
        Ok(self.remote.get_or_init(|| r))
    }

    pub(crate) fn pid(&self) -> i64 {
        self.meta.project_id
    }

    pub(crate) fn project(&self) -> ProjectInfo {
        self.st().project().ok().flatten().unwrap_or_else(|| ProjectInfo {
            id: self.meta.project_id,
            name: self.meta.project.clone(),
            engine: Engine::Other,
            lock_patterns: vec![],
            head: 0,
            created: self.meta.created,
            files: 0,
            size: 0,
        })
    }

    /// Fetches the project (lock patterns may have changed) and applies it.
    pub(crate) fn refresh_project(&self) -> Result<ProjectInfo> {
        let all = self.remote()?.projects()?;
        let p = all.into_iter().find(|p| p.id == self.meta.project_id).ok_or_else(|| {
            AmbarError::new(Code::NotFound, format!("The project {} no longer exists on the server.", self.meta.project))
                .hint("Ask the server's admin; your files here are untouched.")
        })?;
        self.set_project(&p)?;
        Ok(p)
    }

    pub(crate) fn set_project(&self, p: &ProjectInfo) -> Result<()> {
        let old = self.project();
        self.st().set_project(p)?;
        if old.lock_patterns != p.lock_patterns {
            *self.rules.lock().unwrap() = None;
            self.apply_rules()?;
        }
        Ok(())
    }

    pub(crate) fn lock_rules(&self) -> Arc<LockRules> {
        let pats = self.project().lock_patterns;
        let mut g = self.rules.lock().unwrap();
        if let Some((p, r)) = g.as_ref()
            && *p == pats
        {
            return r.clone();
        }
        let r = Arc::new(LockRules::new(&pats).unwrap_or_else(|_| LockRules::new(&[]).unwrap()));
        *g = Some((pats, r.clone()));
        r
    }

    /// Lockability changed: update rows and the read-only bits.
    fn apply_rules(&self) -> Result<()> {
        let rules = self.lock_rules();
        let st = self.st();
        let held = st.held()?;
        let rows = st.rows()?;
        st.tx(|s| {
            for (k, mut r) in rows {
                let l = rules.lockable(&r.path);
                if l != r.lockable {
                    r.lockable = l;
                    s.put_row(&r)?;
                    let _ = fsx::set_writable(&paths::to_disk(&self.root, &r.path), !l || held.contains_key(&k));
                }
            }
            Ok(())
        })
    }

    /// Takes the workspace lock, waiting up to 30 s, and repairs what a killed process left behind.
    pub(crate) fn lock(&self) -> Result<WsLock> {
        let f = fs::OpenOptions::new().create(true).truncate(false).write(true).open(self.dot.join("lock"))?;
        let start = Instant::now();
        loop {
            match f.try_lock() {
                Ok(()) => break,
                Err(_) if start.elapsed() < Duration::from_secs(30) => std::thread::sleep(Duration::from_millis(100)),
                Err(_) => {
                    return Err(AmbarError::new(Code::WorkspaceBusy, "Another Ambar command is working in this workspace.")
                        .hint("Wait for it to finish (a large sync can take a while), then run this command again."));
                }
            }
        }
        let l = WsLock { _file: f };
        self.recover()?;
        Ok(l)
    }

    /// For read-only operations: the lock if nobody else has it.
    pub(crate) fn try_lock(&self) -> Option<WsLock> {
        let f = fs::OpenOptions::new().create(true).truncate(false).write(true).open(self.dot.join("lock")).ok()?;
        f.try_lock().ok()?;
        Some(WsLock { _file: f })
    }

    /// Staging for work done without the workspace lock; [`fsx::recover`] leaves it alone.
    fn free_tmp(&self) -> Result<PathBuf> {
        let d = self.tmp.join(fsx::FREE);
        fs::create_dir_all(&d)?;
        Ok(d)
    }

    fn recover(&self) -> Result<()> {
        let orphans = fsx::recover(&self.root, &self.tmp);
        if !orphans.is_empty() {
            let mut b = self.trash_dir.begin("recovered");
            for (rel, p) in orphans {
                b.put(&rel, &p)?;
            }
            b.finish()?;
        }
        Ok(())
    }

    pub(crate) fn disk(&self, path: &str) -> PathBuf {
        paths::to_disk(&self.root, path)
    }

    /// Parses path arguments; folders known only from the state count as folders.
    pub(crate) fn selection(&self, args: &[String]) -> Result<Selection> {
        if args.iter().all(|a| a.trim().is_empty()) {
            return Ok(Selection::all());
        }
        let rows = self.st().rows()?;
        let mut dirs = HashSet::new();
        for k in rows.keys() {
            let mut p = k.as_str();
            while let Some((d, _)) = p.rsplit_once('/') {
                if !dirs.insert(d.to_string()) {
                    break;
                }
                p = d;
            }
        }
        Selection::parse(&self.root, args, |k| dirs.contains(k))
    }

    /// Compares disk and state for the selected paths. Never writes files; refreshes the state's
    /// caches only when `write` (the caller holds the workspace lock, or got it).
    pub(crate) fn scan(&self, sel: &Selection, opts: ScanOpts, write: bool) -> Result<ScanResult> {
        let (rows, conflicts, mut hashes) = {
            let st = self.st();
            (st.rows()?, st.conflicts()?, st.hashes()?)
        };
        let mut disk: HashMap<String, Disk> = HashMap::new();
        let mut notes = Vec::new();
        let scope = sel.walk_scope();
        if !scope.is_empty() {
            let w = scan::walk(&self.root, &scope);
            disk.extend(w.files.into_iter().filter(|(k, _)| sel.matches(k)));
            notes = w.notes;
            self.ctx.progress.update("scan", disk.len() as u64, disk.len() as u64);
        }
        let mut ig = IgnoreCheck::new(&self.root);
        for (key, path) in sel.exact_paths() {
            if disk.contains_key(&key) {
                continue;
            }
            // The given spelling first: after a case-only rename the row's spelling is gone.
            let found = scan::stat(&self.root, &path)
                .or_else(|| rows.get(&key).filter(|r| r.path != path).and_then(|r| scan::stat(&self.root, &r.path)));
            if let Some(d) = found
                && (rows.contains_key(&key) || opts.ignored_too || !ig.ignored(&d.path))
            {
                disk.insert(key, d);
            }
        }
        // Tracked files the walk did not see: ignored since, or deleted.
        for (k, r) in &rows {
            if !disk.contains_key(k)
                && sel.matches(k)
                && let Some(d) = scan::stat(&self.root, &r.path)
            {
                disk.insert(k.clone(), d);
            }
        }
        let mut keys: Vec<&String> =
            rows.keys().filter(|k| sel.matches(k)).chain(disk.keys()).chain(conflicts.keys().filter(|k| sel.matches(k))).collect();
        keys.sort();
        keys.dedup();
        let deleted_sizes: HashSet<u64> =
            rows.iter().filter(|(k, _)| sel.matches(k) && !disk.contains_key(*k)).map(|(_, r)| r.size).collect();

        let mut entries: Vec<Entry> = Vec::with_capacity(keys.len());
        let mut to_hash: Vec<usize> = Vec::new();
        for k in keys {
            let row = rows.get(k).cloned();
            let d = disk.get(k).cloned();
            let mut e = Entry {
                key: k.clone(),
                path: d.as_ref().map(|d| d.path.clone()).or_else(|| row.as_ref().map(|r| r.path.clone())).unwrap_or_else(|| k.clone()),
                row,
                disk: d,
                state: FileState::Unchanged,
                manifest: None,
                moved_from: None,
                moved_to: None,
                conflict: conflicts.get(k).cloned(),
                seen_ns: 0,
                read_error: None,
            };
            if e.path == *k
                && let Some(c) = &e.conflict
            {
                e.path = c.path.clone();
            }
            match (&e.row, &e.disk) {
                (Some(r), Some(d)) => {
                    if r.clean(d.size, d.mtime_ns) && (r.path == d.path || !opts.manifests) {
                        e.state = if r.path != d.path { FileState::Modified } else { FileState::Unchanged };
                        e.seen_ns = r.seen_ns;
                    } else if let Some(h) = hashes.get(k).filter(|h| h.valid(d.size, d.mtime_ns)) {
                        e.seen_ns = h.seen_ns;
                        e.state =
                            if h.manifest.file_id != r.file_id || r.path != d.path { FileState::Modified } else { FileState::Unchanged };
                        e.manifest = Some(h.manifest.clone());
                    } else if d.size != r.size && !opts.manifests {
                        e.state = FileState::Modified;
                    } else {
                        to_hash.push(entries.len());
                    }
                }
                (None, Some(d)) => {
                    e.state = FileState::Added;
                    if let Some(h) = hashes.get(k).filter(|h| h.valid(d.size, d.mtime_ns)) {
                        e.seen_ns = h.seen_ns;
                        e.manifest = Some(h.manifest.clone());
                    } else if opts.manifests || (d.size > 0 && deleted_sizes.contains(&d.size)) {
                        to_hash.push(entries.len());
                    }
                }
                (Some(_), None) => e.state = FileState::Deleted,
                (None, None) => e.state = FileState::Missing,
            }
            entries.push(e);
        }

        let total = to_hash.len() as u64;
        if total > 0 {
            self.ctx.progress.update("hash", 0, total);
        }
        let done = std::sync::atomic::AtomicU64::new(0);
        let hashed: Vec<(usize, Result<fsx::Hashed>)> = to_hash
            .par_iter()
            .map(|&i| {
                let r = fsx::hash_file(&self.disk(&entries[i].path));
                let n = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                self.ctx.progress.update("hash", n, total);
                (i, r)
            })
            .collect();
        let mut touched: Vec<(String, u64, i64, i64)> = Vec::new();
        let mut new_hashes: Vec<(String, HashRow)> = Vec::new();
        for (i, r) in hashed {
            let e = &mut entries[i];
            match r {
                Ok((m, meta, seen)) => {
                    let (size, mtime) = (meta.len(), fsx::mtime_ns(&meta));
                    e.seen_ns = seen;
                    if let Some(d) = e.disk.as_mut() {
                        d.size = size;
                        d.mtime_ns = mtime;
                    }
                    match &e.row {
                        Some(row) if row.file_id == m.file_id => {
                            e.state = if row.path != e.path { FileState::Modified } else { FileState::Unchanged };
                            touched.push((e.key.clone(), size, mtime, seen));
                        }
                        Some(_) => {
                            e.state = FileState::Modified;
                            new_hashes.push((e.key.clone(), HashRow { size, mtime_ns: mtime, seen_ns: seen, manifest: m.clone() }));
                        }
                        None => new_hashes.push((e.key.clone(), HashRow { size, mtime_ns: mtime, seen_ns: seen, manifest: m.clone() })),
                    }
                    e.manifest = Some(m);
                }
                Err(err) => {
                    notes.push(format!("{}: {}", e.path, err.message));
                    if e.row.is_some() {
                        e.state = FileState::Modified;
                    }
                    let code = if err.code == Code::FileChanged { Code::FileChanged } else { Code::FileInUse };
                    e.read_error = Some(PathProblem {
                        path: e.path.clone(),
                        code,
                        message: format!(
                            "could not be read ({}); close the program that has it open and run the command again",
                            err.message
                        ),
                    });
                }
            }
        }
        if write && (!touched.is_empty() || !new_hashes.is_empty()) {
            let st = self.st();
            st.tx(|s| {
                for (k, size, mtime, seen) in &touched {
                    s.touch(k, *size, *mtime, *seen)?;
                    s.del_hash(k)?;
                }
                for (k, h) in &new_hashes {
                    s.put_hash(k, h)?;
                }
                Ok(())
            })?;
            for (k, h) in new_hashes {
                hashes.insert(k, h);
            }
        }

        // Moves: a deleted and an added file with the same non-empty content.
        let mut gone: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, e) in entries.iter().enumerate() {
            if e.state == FileState::Deleted
                && e.conflict.is_none()
                && let Some(r) = &e.row
                && r.size > 0
            {
                gone.entry(r.file_id.clone()).or_default().push(i);
            }
        }
        if !gone.is_empty() {
            for i in 0..entries.len() {
                let e = &entries[i];
                if e.state != FileState::Added || e.conflict.is_some() {
                    continue;
                }
                let Some(m) = &e.manifest else { continue };
                if m.size == 0 {
                    continue;
                }
                if let Some(j) = gone.get_mut(&m.file_id).and_then(|v| v.pop()) {
                    let from = entries[j].path.clone();
                    let to = entries[i].path.clone();
                    entries[j].moved_to = Some(to);
                    entries[i].state = FileState::Moved;
                    entries[i].moved_from = Some(from);
                }
            }
        }
        for e in entries.iter_mut() {
            if e.conflict.is_some() {
                e.state = FileState::Conflict;
            }
        }
        entries.retain(|e| e.state != FileState::Missing || e.conflict.is_some());
        Ok(ScanResult { entries, notes })
    }

    /// Sets the read-only bit of a lockable file: writable only while this workspace holds its lock.
    /// A path from the server that may be touched here: canonical (no `..`, drive, `.ambar`…) and
    /// with no link or junction on the way.
    pub(crate) fn server_path_ok(&self, p: &str) -> bool {
        paths::normalize(p).is_ok_and(|n| n == p) && fsx::parents_are_plain(&self.root, p)
    }

    /// The granted paths of a lock or unlock reply that were asked for and are safe to touch.
    pub(crate) fn granted<'a>(&self, asked: impl IntoIterator<Item = &'a String>, granted: Vec<String>) -> Vec<String> {
        let asked: HashSet<String> = asked.into_iter().map(|p| paths::key(p)).collect();
        granted.into_iter().filter(|p| asked.contains(&paths::key(p)) && self.server_path_ok(p)).collect()
    }

    pub(crate) fn fix_mode(&self, path: &str, lockable: bool, held: bool) {
        let _ = fsx::set_writable(&self.disk(path), !lockable || held);
    }

    pub fn info(&self) -> WorkspaceInfo {
        WorkspaceInfo {
            root: self.root.to_string_lossy().into_owned(),
            workspace: self.meta.id.clone(),
            project: self.project(),
            server: self.server.as_ref().map(|s| s.entry.name.clone()).unwrap_or_default(),
            user: self.server.as_ref().map(|s| s.entry.user.clone()).unwrap_or_default(),
            server_id: self.meta.server_id.clone(),
            role: self.server.as_ref().map(|s| s.entry.role).unwrap_or(Role::Member),
        }
    }

    fn lock_view(&self, l: &LockInfo) -> LockView {
        LockView {
            user: l.user.clone(),
            mine: l.workspace == self.meta.id,
            agent: l.agent.clone(),
            device: l.device.clone(),
            since: l.since,
        }
    }

    fn file_info_of(&self, e: &Entry, rules: &LockRules, head: Option<&FileHead>, lock: Option<&LockInfo>, held: bool) -> FileInfo {
        let lockable = rules.lockable(&e.path);
        let have_rev = e.row.as_ref().map(|r| r.rev).unwrap_or(0);
        let mut warnings = Vec::new();
        let changed = e.changed();
        if changed && lockable && e.row.is_some() && lock.is_none() && !held {
            warnings.push(Warning::NotCheckedOut);
        }
        if changed && lock.is_some_and(|l| l.workspace != self.meta.id) {
            warnings.push(Warning::LockedByOther);
        }
        let head_rev = head.map(|h| h.rev).unwrap_or(0);
        if changed && head.is_some_and(|h| h.rev > have_rev && !(h.deleted && e.row.is_none())) {
            warnings.push(Warning::Outdated);
        }
        FileInfo {
            path: e.path.clone(),
            state: e.state,
            tracked: e.row.is_some(),
            lockable,
            writable: e.disk.as_ref().is_some_and(|d| !d.readonly),
            have_rev,
            head_rev,
            head_deleted: head.is_some_and(|h| h.deleted),
            size: e.disk.as_ref().map(|d| d.size).or(e.row.as_ref().map(|r| r.size)).unwrap_or(0),
            lock: lock.map(|l| self.lock_view(l)),
            moved_from: e.moved_from.clone(),
            warnings,
            mergeable: !lockable
                && match (&e.conflict, &e.disk) {
                    (Some(_), Some(d)) => {
                        d.size as usize <= merge::MAX_TEXT && fs::read(self.disk(&e.path)).is_ok_and(|b| merge::is_text(&b))
                    }
                    (Some(_), None) => false,
                    (None, _) => true,
                },
        }
    }

    /// Heads and locks of these paths; empty maps when the server cannot be reached.
    fn heads_and_locks(&self, list: &[String]) -> (HashMap<String, FileHead>, HashMap<String, LockInfo>) {
        let (mut heads, mut locks) = (HashMap::new(), HashMap::new());
        if list.is_empty() {
            return (heads, locks);
        }
        if let Ok(r) = self.remote()
            && let Ok(h) = r.files(self.pid(), list.to_vec(), None)
        {
            heads = h.into_iter().map(|h| (paths::key(&h.path), h)).collect();
            if let Ok(l) = r.locks(self.pid()) {
                locks = l.into_iter().map(|l| (paths::key(&l.path), l)).collect();
            }
        }
        (heads, locks)
    }

    /// A sorted page of the tracked files whose path contains `filter` (case-insensitive; a glob if
    /// it has `*`). No walk: only the page is looked at on disk. `limit` 0: all. Works offline.
    pub fn files(&self, filter: Option<&str>, limit: u64, offset: u64) -> Result<FileList> {
        let rows = self.st().rows()?;
        let conflicts = self.st().conflicts()?;
        let filter = filter.map(str::trim).filter(|f| !f.is_empty()).map(|f| paths::key(&f.replace('\\', "/")));
        let glob = match &filter {
            Some(f) if f.contains('*') => Some(
                globset::GlobBuilder::new(f)
                    .literal_separator(false)
                    .build()
                    .map_err(|e| AmbarError::invalid(format!("Bad pattern {f:?}: {e}")))?
                    .compile_matcher(),
            ),
            _ => None,
        };
        let mut all: Vec<&String> = rows
            .iter()
            .map(|(k, r)| (k, &r.path))
            .chain(conflicts.iter().filter(|(k, _)| !rows.contains_key(*k)).map(|(k, c)| (k, &c.path)))
            .filter(|(k, _)| match (&glob, &filter) {
                (Some(g), _) => g.is_match(k.as_str()),
                (None, Some(f)) => k.contains(f.as_str()),
                (None, None) => true,
            })
            .map(|(_, p)| p)
            .collect();
        all.sort();
        let total = all.len() as u64;
        let take = if limit == 0 { usize::MAX } else { limit as usize };
        let page: Vec<String> = all.into_iter().skip(offset as usize).take(take).cloned().collect();
        let guard = self.try_lock();
        let scan = self.scan(&Selection::exact(&page), ScanOpts::default(), guard.is_some())?;
        let by_key: HashMap<&str, &Entry> = scan.entries.iter().map(|e| (e.key.as_str(), e)).collect();
        let (heads, locks) = self.heads_and_locks(&page);
        let held = self.st().held()?;
        let rules = self.lock_rules();
        let files = page
            .iter()
            .filter_map(|p| {
                let k = paths::key(p);
                by_key.get(k.as_str()).map(|e| self.file_info_of(e, &rules, heads.get(&k), locks.get(&k), held.contains_key(&k)))
            })
            .collect();
        Ok(FileList { total, files })
    }

    /// One folder level, for the file explorer: only this folder is walked, and the server is asked
    /// once for what is newer and once for the locks. Works offline.
    pub fn browse(&self, path: Option<&str>) -> Result<FolderView> {
        let arg = path.unwrap_or_default().trim();
        let rel = if Path::new(arg).is_absolute() {
            if absolute(Path::new(arg))? == self.root { String::new() } else { paths::from_disk(&self.root, Path::new(arg))? }
        } else {
            match arg.replace('\\', "/").trim_start_matches("./").trim_end_matches('/') {
                "" | "." => String::new(),
                p => paths::normalize(p)?,
            }
        };
        let on_disk = if rel.is_empty() { self.root.clone() } else { self.disk(&rel) };
        let is_dir = on_disk.is_dir();
        // An absolute path is never taken for a pattern: folders may be called `[Old]`.
        let sel = if rel.is_empty() { Selection::all() } else { self.selection(&[on_disk.to_string_lossy().into_owned()])? };
        if !is_dir && sel.exact_paths().iter().any(|(_, p)| scan::stat(&self.root, p).is_some()) {
            return Err(AmbarError::invalid(format!("{rel} is a file, not a folder.")).hint("Browse the folder it is in."));
        }
        let guard = self.try_lock();
        let scan = self.scan(&sel, ScanOpts::default(), guard.is_some())?;
        let prefix = if rel.is_empty() { String::new() } else { format!("{}/", paths::key(&rel)) };

        let synced_to = self.st().synced_to()?;
        let (mut tree, mut locks) = (HashMap::new(), HashMap::new());
        let mut online = false;
        if let Ok(r) = self.remote()
            && let Ok(t) = r.tree(self.pid(), synced_to, None)
            && let Ok(l) = r.locks(self.pid())
        {
            online = true;
            let here = |p: &str| paths::key(p).starts_with(&prefix) && paths::normalize(p).is_ok_and(|n| n == p);
            tree = t.files.into_iter().filter(|f| here(&f.path)).map(|f| (paths::key(&f.path), f)).collect::<HashMap<_, _>>();
            locks = l.into_iter().filter(|l| here(&l.path)).map(|l| (paths::key(&l.path), l)).collect::<HashMap<_, _>>();
        }
        let mut held = self.st().held()?;
        if online {
            held = locks.iter().filter(|(_, l)| l.workspace == self.meta.id).map(|(k, l)| (k.clone(), l.path.clone())).collect();
        }
        let rules = self.lock_rules();
        let mut folders: BTreeMap<String, FolderInfo> = BTreeMap::new();
        let mut files: BTreeMap<String, FileInfo> = BTreeMap::new();
        // The folder of this level that holds `path` (whose key is `key`); None for a file right here.
        let mut folder_of = |key: &str, path: &str, add: &dyn Fn(&mut FolderInfo)| -> bool {
            let (Some((k, _)), Some(name)) = (key[prefix.len()..].split_once('/'), path.split('/').nth(prefix.matches('/').count())) else {
                return false;
            };
            add(folders.entry(k.to_string()).or_insert_with(|| FolderInfo { name: name.to_string(), ..Default::default() }));
            true
        };
        let mut known: HashSet<&str> = HashSet::with_capacity(scan.entries.len());
        for e in scan.entries.iter().filter(|e| e.key.starts_with(&prefix)) {
            known.insert(&e.key);
            // The old place of a moved file: the new one stands for both.
            if e.moved_to.is_some() {
                continue;
            }
            let head = tree.get(&e.key);
            let lock = locks.get(&e.key);
            let incoming = head.is_some_and(|h| match &e.row {
                Some(r) => h.deleted || r.rev != h.rev || r.file_id != h.file_id,
                None => !h.deleted,
            });
            let below = folder_of(&e.key, &e.path, &|f| {
                if let Some(d) = &e.disk {
                    f.files += 1;
                    f.size += d.size;
                }
                f.changed += u64::from(e.changed());
                f.locked += u64::from(lock.is_some() || held.contains_key(&e.key));
                f.incoming += u64::from(incoming);
            });
            if !below {
                let mut fi = self.file_info_of(e, &rules, head, lock, held.contains_key(&e.key));
                if online && head.is_none() {
                    fi.head_rev = fi.have_rev;
                }
                files.insert(e.key.clone(), fi);
            }
        }
        // Only on the server so far, or locked without being here.
        let absent: BTreeMap<&String, &String> = tree
            .iter()
            .filter(|(_, f)| !f.deleted)
            .map(|(k, f)| (k, &f.path))
            .chain(locks.iter().map(|(k, l)| (k, &l.path)))
            .filter(|(k, _)| !known.contains(k.as_str()))
            .collect();
        for (k, p) in absent {
            let (head, lock) = (tree.get(k).filter(|h| !h.deleted), locks.get(k));
            let below = folder_of(k, p, &|f| {
                f.locked += u64::from(lock.is_some());
                f.incoming += u64::from(head.is_some());
            });
            if !below {
                let e = Entry {
                    key: k.clone(),
                    path: p.clone(),
                    row: None,
                    disk: None,
                    state: FileState::Missing,
                    manifest: None,
                    moved_from: None,
                    moved_to: None,
                    conflict: None,
                    seen_ns: 0,
                    read_error: None,
                };
                let mut fi = self.file_info_of(&e, &rules, head, lock, held.contains_key(k));
                if let Some(h) = head {
                    fi.size = h.size;
                }
                files.insert(k.clone(), fi);
            }
        }
        if !is_dir && folders.is_empty() && files.is_empty() && known.is_empty() {
            return Err(AmbarError::new(Code::NotFound, format!("There is no folder {rel} in this workspace."))
                .hint("`ambar files` lists the files of the project."));
        }
        Ok(FolderView { path: rel, folders: folders.into_values().collect(), files: files.into_values().collect() })
    }

    pub fn status(&self, paths_: &[String], offline: bool) -> Result<StatusReport> {
        let sel = self.selection(paths_)?;
        let guard = self.try_lock();
        let scan = self.scan(&sel, ScanOpts::default(), guard.is_some())?;
        let synced_to = self.st().synced_to()?;
        let mut notes = scan.notes;
        let mut online = false;
        let mut head = synced_to;
        let mut tree: HashMap<String, FileHead> = HashMap::new();
        let mut locks: Vec<LockInfo> = Vec::new();
        if !offline {
            let fetched = (|| -> Result<(Tree, Vec<LockInfo>)> {
                let r = self.remote()?;
                if guard.is_some() {
                    self.refresh_project()?;
                }
                Ok((r.tree(self.pid(), synced_to, None)?, r.locks(self.pid())?))
            })();
            match fetched {
                Ok((t, l)) => {
                    online = true;
                    head = t.at;
                    for f in t.files {
                        if paths::normalize(&f.path).is_ok_and(|n| n == f.path) {
                            tree.insert(paths::key(&f.path), f);
                        }
                    }
                    locks = l;
                }
                Err(e) if e.code == Code::Offline => notes.push(format!("{} {}", e.message, e.hint.unwrap_or_default())),
                Err(e) => notes.push(format!("Server not consulted: {} {}", e.message, e.hint.unwrap_or_default())),
            }
        }
        let st = self.st();
        let mut held = st.held()?;
        if online {
            let mine: Vec<String> =
                locks.iter().filter(|l| l.workspace == self.meta.id && self.server_path_ok(&l.path)).map(|l| l.path.clone()).collect();
            if guard.is_some() {
                st.replace_held(&mine)?;
            }
            held = mine.iter().map(|p| (paths::key(p), p.clone())).collect();
        }
        drop(st);
        let lock_by_key: HashMap<String, &LockInfo> = locks.iter().map(|l| (paths::key(&l.path), l)).collect();
        let rules = self.lock_rules();
        let meta = self.meta_warnings(&scan.entries);
        let mut changes = Vec::new();
        let mut checked_out = Vec::new();
        let mut conflicts = 0;
        let by_key: HashMap<&str, &Entry> = scan.entries.iter().map(|e| (e.key.as_str(), e)).collect();
        for e in &scan.entries {
            if e.moved_to.is_some() {
                continue;
            }
            let h = held.contains_key(&e.key);
            let mut fi = self.file_info_of(e, &rules, tree.get(&e.key), lock_by_key.get(&e.key).copied(), h);
            if fi.head_rev == 0 && online && !tree.contains_key(&e.key) {
                fi.head_rev = fi.have_rev;
            }
            if meta.contains(&e.key) {
                fi.warnings.push(Warning::MetaMismatch);
            }
            if e.state == FileState::Conflict {
                conflicts += 1;
            }
            if e.changed() {
                changes.push(fi);
            } else if h {
                checked_out.push(fi);
            }
        }
        // Locked here but neither changed nor on disk (a reserved name, say).
        for (k, p) in &held {
            if !by_key.contains_key(k.as_str()) && sel.matches(k) {
                let e = Entry {
                    key: k.clone(),
                    path: p.clone(),
                    row: None,
                    disk: None,
                    state: FileState::Missing,
                    manifest: None,
                    moved_from: None,
                    moved_to: None,
                    conflict: None,
                    seen_ns: 0,
                    read_error: None,
                };
                checked_out.push(self.file_info_of(&e, &rules, tree.get(k), lock_by_key.get(k).copied(), true));
            }
        }
        let rows = self.st().rows()?;
        let mut incoming: Vec<IncomingFile> = tree
            .values()
            .filter(|f| sel.matches(&paths::key(&f.path)))
            .filter(|f| {
                let r = rows.get(&paths::key(&f.path));
                if f.deleted { r.is_some() } else { r.is_none_or(|r| r.rev != f.rev || r.file_id != f.file_id) }
            })
            .map(|f| IncomingFile { path: f.path.clone(), deleted: f.deleted, rev: f.rev, size: f.size })
            .collect();
        incoming.sort_by(|a, b| a.path.cmp(&b.path));
        let incoming_total = incoming.len() as u64;
        incoming.truncate(1000);
        let others: Vec<LockInfo> =
            locks.into_iter().filter(|l| l.workspace != self.meta.id && sel.matches(&paths::key(&l.path))).collect();
        if online && incoming_total > 0 {
            notes.push(format!("{incoming_total} files are newer on the server: run `ambar sync`."));
        }
        if conflicts > 0 {
            notes.push("Resolve conflicts with `ambar resolve <path> --using mine|theirs|merged`.".into());
        }
        // Shared as an empty folder, and the game project was created in it afterwards.
        if self.project().engine == Engine::Other {
            let name = match rules::find_engine(&self.root).0 {
                Engine::Unreal => Some(("Unreal", "`ambar rules --engine unreal`")),
                Engine::Unity => Some(("Unity", "`ambar rules --engine unity`")),
                Engine::Godot => Some(("Godot", "`ambar rules --engine godot`")),
                Engine::Other => None,
            };
            if let Some((n, cmd)) = name {
                notes.push(format!(
                    "There is a game project ({n}) here now, but its lock and ignore rules are not set up. An admin should run {cmd} before the next submit."
                ));
            }
        }
        Ok(StatusReport {
            workspace: self.info(),
            online,
            synced_to,
            head,
            changes,
            checked_out,
            others,
            incoming,
            incoming_total,
            conflicts,
            notes,
        })
    }

    /// Unity: an added or deleted asset (or folder) under Assets/ whose `.meta` counterpart is not
    /// changed along with it, and the other way round. Returns the keys to warn about.
    pub(crate) fn meta_warnings(&self, entries: &[Entry]) -> HashSet<String> {
        let mut out = HashSet::new();
        if self.project().engine != Engine::Unity {
            return out;
        }
        let kind = |e: &Entry| match e.state {
            FileState::Added | FileState::Moved => Some(true),
            FileState::Deleted => Some(false),
            _ => None,
        };
        let changes: HashMap<&str, bool> = entries.iter().filter_map(|e| kind(e).map(|added| (e.key.as_str(), added))).collect();
        let present = |key: &str| entries.iter().any(|e| e.key == key && e.disk.is_some());
        let tracked_under = |dir: &str| entries.iter().any(|e| e.row.is_some() && e.key.starts_with(&format!("{dir}/")));
        for e in entries {
            let Some(added) = kind(e) else { continue };
            let k = e.key.as_str();
            if !k.starts_with("assets/") {
                continue;
            }
            let counterpart = match k.strip_suffix(".meta") {
                Some(asset) => asset.to_string(),
                None => format!("{k}.meta"),
            };
            let ok = match changes.get(counterpart.as_str()) {
                Some(a) => *a == added,
                // A .meta whose folder asset exists on disk (folders are not files).
                None => k.ends_with(".meta") && self.disk(&counterpart).is_dir() && added,
            };
            if !ok && !(added && !k.ends_with(".meta") && present(&counterpart) && changes.contains_key(counterpart.as_str())) {
                out.insert(e.key.clone());
            }
            // New folders need their own .meta.
            if added && !k.ends_with(".meta") {
                let mut dir = k;
                while let Some((d, _)) = dir.rsplit_once('/') {
                    if d == "assets" || tracked_under(d) {
                        break;
                    }
                    if !changes.get(format!("{d}.meta").as_str()).copied().unwrap_or(false) {
                        out.insert(e.key.clone());
                    }
                    dir = d;
                }
            }
        }
        out
    }

    /// One result per path, in order. No walk; one or two requests; works offline (head_rev 0).
    pub fn file_info(&self, paths_: &[String]) -> Result<Vec<FileInfo>> {
        let mut norm = Vec::with_capacity(paths_.len());
        for p in paths_ {
            let a = p.trim();
            let rel = if Path::new(a).is_absolute() {
                paths::from_disk(&self.root, Path::new(a))?
            } else {
                paths::normalize(a.replace('\\', "/").trim_start_matches("./").trim_end_matches('/'))?
            };
            norm.push(rel);
        }
        let guard = self.try_lock();
        let sel = Selection::exact(&norm);
        let scan = self.scan(&sel, ScanOpts::default(), guard.is_some())?;
        let by_key: HashMap<&str, &Entry> = scan.entries.iter().map(|e| (e.key.as_str(), e)).collect();
        let (heads, locks) = self.heads_and_locks(&norm);
        let held = self.st().held()?;
        let rules = self.lock_rules();
        let mut ig = IgnoreCheck::new(&self.root);
        let mut out = Vec::with_capacity(norm.len());
        for p in &norm {
            let k = paths::key(p);
            let missing = Entry {
                key: k.clone(),
                path: p.clone(),
                row: None,
                disk: None,
                state: FileState::Missing,
                manifest: None,
                moved_from: None,
                moved_to: None,
                conflict: None,
                seen_ns: 0,
                read_error: None,
            };
            let e = by_key.get(k.as_str()).copied();
            let mut fi = match e {
                Some(e) => self.file_info_of(e, &rules, heads.get(&k), locks.get(&k), held.contains_key(&k)),
                None => {
                    let mut e = missing;
                    if let Some(d) = scan::stat(&self.root, p).filter(|_| ig.ignored(p)) {
                        e.disk = Some(d);
                        e.state = FileState::Ignored;
                    }
                    self.file_info_of(&e, &rules, heads.get(&k), locks.get(&k), held.contains_key(&k))
                }
            };
            if let Some(h) = heads.get(&k)
                && h.rev == 0
            {
                fi.head_rev = 0;
            }
            out.push(fi);
        }
        Ok(out)
    }

    pub fn edit(&self, paths_: &[String], offline: bool) -> Result<EditReport> {
        need_paths("edit", paths_)?;
        let _l = self.lock()?;
        let sel = self.selection(paths_)?;
        let scan = self.scan(&sel, ScanOpts { ignored_too: true, ..Default::default() }, true)?;
        let unmatched = sel.unmatched(scan.entries.iter().map(|e| e.key.as_str()));
        if !unmatched.is_empty() {
            return Err(scan::not_found(unmatched));
        }
        let targets: Vec<&Entry> = scan.entries.iter().filter(|e| e.disk.is_some() || e.row.is_some()).collect();
        let mut report = EditReport::default();
        if offline {
            for e in targets {
                if e.disk.is_some() {
                    match fsx::set_writable(&self.disk(&e.path), true) {
                        Ok(()) => report.done.push(e.path.clone()),
                        Err(err) => report.denied.push(fsx::io_problem(&e.path, &err)),
                    }
                }
            }
            return Ok(report);
        }
        let remote = self.remote()?.clone();
        self.refresh_project()?;
        let heads: HashMap<String, FileHead> = remote
            .files(self.pid(), targets.iter().map(|e| e.path.clone()).collect(), None)?
            .into_iter()
            .map(|h| (paths::key(&h.path), h))
            .collect();
        let current = |k: &str| heads.get(k).map(|h| if h.deleted { 0 } else { h.rev }).unwrap_or(0);
        let mut to_sync = Vec::new();
        let mut lockable_targets = Vec::new();
        for e in &targets {
            let have = e.row.as_ref().map(|r| r.rev).unwrap_or(0);
            let head = current(&e.key);
            if head != have {
                if e.state == FileState::Unchanged || (e.row.is_none() && e.disk.is_none()) {
                    to_sync.push(e.path.clone());
                } else {
                    report.denied.push(PathProblem {
                        path: e.path.clone(),
                        code: Code::Outdated,
                        message: format!(
                            "changed here and also on the server (revision {head}); run `ambar sync {}` first, then edit again",
                            e.path
                        ),
                    });
                    continue;
                }
            }
            lockable_targets.push(*e);
        }
        if !to_sync.is_empty() {
            let r = self.sync_sel(&Selection::exact(&to_sync), None)?;
            let bad: HashSet<String> =
                r.skipped.iter().map(|p| paths::key(&p.path)).chain(r.conflicts.iter().map(|p| paths::key(p))).collect();
            for p in &to_sync {
                if bad.contains(&paths::key(p)) {
                    report.denied.push(PathProblem {
                        path: p.clone(),
                        code: Code::Outdated,
                        message: "could not be updated to the latest revision".into(),
                    });
                } else {
                    report.synced.push(p.clone());
                }
            }
            lockable_targets.retain(|e| !bad.contains(&e.key));
        }
        if lockable_targets.is_empty() {
            return Ok(report);
        }
        // The revision really here (after the sync above), not the server's: the server refuses a
        // lock on an outdated base, so nobody edits a stale binary under a lock.
        let rows = self.st().rows()?;
        let req = LockRequest {
            workspace: self.meta.id.clone(),
            device: fsx::hostname(),
            agent: self.ctx.agent.clone(),
            files: lockable_targets
                .iter()
                .map(|e| LockFile { path: e.path.clone(), base_rev: rows.get(&e.key).map(|r| r.rev).unwrap_or(0) })
                .collect(),
        };
        let reply = remote.lock(self.pid(), &req)?;
        let granted = self.granted(req.files.iter().map(|f| &f.path), reply.granted);
        let st = self.st();
        for p in &granted {
            st.set_held(p, true)?;
            let d = self.disk(p);
            if d.exists() {
                let _ = fsx::set_writable(&d, true);
            }
            report.done.push(p.clone());
        }
        drop(st);
        for mut d in reply.denied {
            if d.code == Code::Locked {
                d.message = format!("{}; ask them to submit or unlock it (`ambar locks` shows who).", d.message.trim_end_matches('.'));
            } else if d.code == Code::Outdated {
                d.message = format!("{}; run `ambar sync {}` and try again.", d.message.trim_end_matches('.'), d.path);
            }
            report.denied.push(d);
        }
        Ok(report)
    }

    pub fn unlock(&self, paths_: &[String], force: bool) -> Result<EditReport> {
        need_paths("unlock", paths_)?;
        let _l = self.lock()?;
        let sel = self.selection(paths_)?;
        let scan = self.scan(&sel, ScanOpts::default(), true)?;
        let remote = self.remote()?.clone();
        let locks = remote.locks(self.pid())?;
        let held = self.st().held()?;
        let mut targets: BTreeMap<String, String> = BTreeMap::new();
        for e in &scan.entries {
            targets.insert(e.key.clone(), e.path.clone());
        }
        for (k, p) in &held {
            if sel.matches(k) {
                targets.insert(k.clone(), p.clone());
            }
        }
        for l in &locks {
            let k = paths::key(&l.path);
            if sel.matches(&k) && (force || l.workspace == self.meta.id) {
                targets.insert(k, l.path.clone());
            }
        }
        let unmatched = sel.unmatched(targets.keys().map(String::as_str));
        if !unmatched.is_empty() {
            return Err(scan::not_found(unmatched));
        }
        let by_key: HashMap<&str, &Entry> = scan.entries.iter().map(|e| (e.key.as_str(), e)).collect();
        let mut report = EditReport::default();
        let mut send = Vec::new();
        for (k, p) in &targets {
            if !force && by_key.get(k.as_str()).is_some_and(|e| e.changed()) {
                report.denied.push(PathProblem {
                    path: p.clone(),
                    code: Code::Invalid,
                    message: format!(
                        "changed here, so the lock stays: submit it (`ambar submit -m \"…\" {p}`) or undo the change (`ambar revert {p}`); `--force` unlocks anyway"
                    ),
                });
            } else {
                send.push(p.clone());
            }
        }
        if !send.is_empty() {
            let reply = remote.unlock(self.pid(), &UnlockRequest { workspace: self.meta.id.clone(), paths: send.clone(), force })?;
            let rules = self.lock_rules();
            let st = self.st();
            for p in self.granted(&send, reply.granted) {
                st.set_held(&p, false)?;
                self.fix_mode(&p, rules.lockable(&p), false);
                report.done.push(p);
            }
            report.denied.extend(reply.denied);
        }
        Ok(report)
    }

    pub fn history(&self, path: Option<&str>, limit: Option<u32>, before: Option<u64>) -> Result<Vec<ChangeInfo>> {
        let path = match path.map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => Some(self.one_path(p)?),
            None => None,
        };
        self.remote()?.history(self.pid(), path.as_deref(), before, limit)
    }

    pub(crate) fn one_path(&self, p: &str) -> Result<String> {
        let p = p.trim();
        if Path::new(p).is_absolute() {
            paths::from_disk(&self.root, Path::new(p))
        } else {
            paths::normalize(p.replace('\\', "/").trim_start_matches("./").trim_end_matches('/'))
        }
    }

    pub fn show(&self, change: u64) -> Result<ChangeDetail> {
        self.remote()?.change(self.pid(), change)
    }

    pub fn locks(&self) -> Result<Vec<LockInfo>> {
        self.remote()?.locks(self.pid())
    }

    pub fn shelves(&self) -> Result<Vec<ShelfInfo>> {
        self.remote()?.shelves(self.pid())
    }

    pub fn shelf_delete(&self, id: i64) -> Result<()> {
        self.remote()?.shelf_delete(self.pid(), id)
    }

    pub fn trash(&self) -> Result<Vec<TrashEntry>> {
        self.trash_dir.list()
    }

    pub fn rules(&self, add: &[String], remove: &[String]) -> Result<ProjectInfo> {
        let p = self.refresh_project()?;
        let rm: HashSet<String> = remove.iter().map(|r| r.trim().to_string()).collect();
        let mut pats: Vec<String> = p.lock_patterns.into_iter().filter(|x| !rm.contains(x)).collect();
        for a in add.iter().map(|a| a.trim()).filter(|a| !a.is_empty()) {
            if !pats.iter().any(|x| x == a) {
                pats.push(a.to_string());
            }
        }
        LockRules::new(&pats)?;
        let _l = self.lock()?;
        let p = self.remote()?.update_project(self.pid(), &UpdateProject { name: None, engine: None, lock_patterns: Some(pats) })?;
        self.set_project(&p)?;
        Ok(p)
    }

    /// The bytes of `path` on disk (`change` None) or as of `change`. For previews.
    pub fn read_file(&self, path: &str, change: Option<u64>) -> Result<Vec<u8>> {
        let path = self.one_path(path)?;
        match change {
            None => {
                let d = scan::stat(&self.root, &path).ok_or_else(|| AmbarError::new(Code::NotFound, format!("{path} is not on disk.")))?;
                if d.size > 512 << 20 {
                    return Err(AmbarError::invalid(format!("{path} is too large to preview.")));
                }
                Ok(fs::read(self.disk(&path))?)
            }
            Some(n) => {
                let m = self.manifest_at(&path, n)?;
                if m.size > 512 << 20 {
                    return Err(AmbarError::invalid(format!("{path} is too large to preview.")));
                }
                crate::transfer::fetch_bytes(self.remote()?, self.pid(), &self.free_tmp()?, &m, &Default::default())
            }
        }
    }

    pub(crate) fn manifest_at(&self, path: &str, change: u64) -> Result<Manifest> {
        let r = self.remote()?;
        let h = r.files(self.pid(), vec![path.to_string()], Some(change))?.into_iter().next();
        let h = h.filter(|h| h.rev > 0 && !h.deleted).ok_or_else(|| {
            AmbarError::new(Code::NotFound, format!("{path} did not exist as of change {change}."))
                .hint(format!("`ambar history {path}` lists its changes."))
        })?;
        self.manifest(&h.file_id)
    }

    pub(crate) fn manifest(&self, id: &str) -> Result<Manifest> {
        let ms = self.manifests(&[id.to_string()])?;
        ms.into_values().next().ok_or_else(|| AmbarError::new(Code::Corrupt, format!("The server has no manifest for {id}.")))
    }

    /// Manifests by file id, each checked for consistency.
    pub(crate) fn manifests(&self, ids: &[String]) -> Result<HashMap<String, Manifest>> {
        let mut want: Vec<String> = ids.iter().filter(|i| !i.is_empty()).cloned().collect();
        want.sort();
        want.dedup();
        if want.is_empty() {
            return Ok(HashMap::new());
        }
        let mut out = HashMap::new();
        for m in self.remote()?.manifests(self.pid(), &want)? {
            ambar_core::chunk::check_manifest(&m).map_err(|e| AmbarError::new(Code::Corrupt, e.message))?;
            out.insert(m.file_id.clone(), m);
        }
        if let Some(miss) = want.iter().find(|i| !out.contains_key(*i)) {
            return Err(AmbarError::new(Code::Corrupt, format!("The server has no manifest for {miss}."))
                .hint("Ask the host to run `ambar verify`."));
        }
        Ok(out)
    }

    /// Writes `path` as of `change` to `out` and returns its size.
    pub fn export(&self, path: &str, change: u64, out: &Path) -> Result<u64> {
        let path = self.one_path(path)?;
        let m = self.manifest_at(&path, change)?;
        let out = absolute(out)?;
        let out = if out.is_dir() { out.join(path.rsplit('/').next().unwrap_or("file")) } else { out };
        if let Ok(rel) = paths::from_disk(&self.root, &out) {
            // Inside the workspace: what is there goes to the trash first. Lock before downloading:
            // taking the lock clears the staging folder.
            let _l = self.lock()?;
            let file = crate::transfer::fetch_file(self.remote()?, self.pid(), &self.tmp, &m, &Default::default())?;
            let mut b = self.trash_dir.begin("export");
            match fsx::put(&self.root, &self.tmp, &rel, Some(&file), &fsx::Expect::Any) {
                Ok(Some(old)) => b.put(&rel, &old)?,
                Ok(None) => {}
                Err(p) => {
                    let _ = fs::remove_file(&file);
                    return Err(AmbarError::new(p.code, format!("{}: {}", p.path, p.message)));
                }
            }
            b.finish()?;
        } else {
            let file = crate::transfer::fetch_file(self.remote()?, self.pid(), &self.free_tmp()?, &m, &Default::default())?;
            if let Some(parent) = out.parent() {
                fs::create_dir_all(parent)?;
            }
            if fs::rename(&file, &out).is_err() {
                let r = fs::copy(&file, &out);
                let _ = fs::remove_file(&file);
                r?;
            }
        }
        Ok(m.size)
    }

    pub fn diff(&self, paths_: &[String], change: Option<u64>) -> Result<DiffReport> {
        let mut files = Vec::new();
        let small = |s: u64| s as usize <= merge::MAX_TEXT;
        match change {
            Some(n) => {
                let sel = self.selection(paths_)?;
                let detail = self.show(n)?;
                let chosen: Vec<&ChangedFile> = detail.changed.iter().filter(|c| sel.matches(&paths::key(&c.path))).collect();
                let mut ids = Vec::new();
                for c in &chosen {
                    if small(c.size) {
                        ids.push(c.file_id.clone());
                    }
                    ids.push(c.prev_file_id.clone());
                }
                let ms = self.manifests(&ids)?;
                for c in chosen {
                    let old = match ms.get(&c.prev_file_id).filter(|m| small(m.size)) {
                        Some(m) => Some(self.fetch(m)?),
                        None if c.prev_file_id.is_empty() => Some(vec![]),
                        None => None,
                    };
                    let new = match (c.op, ms.get(&c.file_id).filter(|m| small(m.size))) {
                        (FileOp::Delete, _) => Some(vec![]),
                        (_, Some(m)) => Some(self.fetch(m)?),
                        _ => None,
                    };
                    let state = match c.op {
                        FileOp::Add if c.moved_from.is_some() => FileState::Moved,
                        FileOp::Add => FileState::Added,
                        FileOp::Edit => FileState::Modified,
                        FileOp::Delete => FileState::Deleted,
                    };
                    let old_size = ms.get(&c.prev_file_id).map(|m| m.size).unwrap_or(0);
                    files.push(diff_file(&c.path, state, old, new, old_size, if c.op == FileOp::Delete { 0 } else { c.size }));
                }
            }
            None => {
                let sel = self.selection(paths_)?;
                let guard = self.try_lock();
                let scan = self.scan(&sel, ScanOpts::default(), guard.is_some())?;
                let unmatched = sel.unmatched(scan.entries.iter().map(|e| e.key.as_str()));
                if !unmatched.is_empty() {
                    return Err(scan::not_found(unmatched));
                }
                let changed: Vec<&Entry> = scan.entries.iter().filter(|e| e.changed() && e.moved_to.is_none()).collect();
                let rows = self.st().rows()?;
                let base_of = |e: &Entry| -> Option<Row> {
                    match (&e.moved_from, &e.row) {
                        (Some(from), _) => rows.get(&paths::key(from)).cloned(),
                        (None, Some(r)) => Some(r.clone()),
                        _ => None,
                    }
                };
                let ids: Vec<String> = changed.iter().filter_map(|e| base_of(e)).filter(|r| small(r.size)).map(|r| r.file_id).collect();
                let ms = if ids.is_empty() { HashMap::new() } else { self.manifests(&ids)? };
                for e in changed {
                    let base = base_of(e);
                    let old = match &base {
                        None => Some(vec![]),
                        Some(r) => match ms.get(&r.file_id) {
                            Some(m) => Some(self.fetch(m)?),
                            None => None,
                        },
                    };
                    let new = match &e.disk {
                        None => Some(vec![]),
                        Some(d) if small(d.size) => fs::read(self.disk(&e.path)).ok(),
                        Some(_) => None,
                    };
                    let old_size = base.as_ref().map(|r| r.size).unwrap_or(0);
                    files.push(diff_file(&e.path, e.state, old, new, old_size, e.disk.as_ref().map(|d| d.size).unwrap_or(0)));
                }
            }
        }
        Ok(DiffReport { files })
    }

    pub(crate) fn fetch(&self, m: &Manifest) -> Result<Vec<u8>> {
        crate::transfer::fetch_bytes(self.remote()?, self.pid(), &self.free_tmp()?, m, &Default::default())
    }
}

fn diff_file(path: &str, state: FileState, old: Option<Vec<u8>>, new: Option<Vec<u8>>, old_size: u64, new_size: u64) -> DiffFile {
    match (old, new) {
        (Some(o), Some(n)) if merge::is_text(&o) && merge::is_text(&n) => {
            DiffFile { path: path.to_string(), state, binary: false, old_size, new_size, text: merge::unified(path, &o, &n) }
        }
        _ => DiffFile { path: path.to_string(), state, binary: true, old_size, new_size, text: String::new() },
    }
}
