//! Operations that write workspace files: sync, revert, resolve, rollback, unshelve, restore.
//!
//! Safety rule: before a file is replaced or removed, either its bytes are known to be on the server
//! (the scan verified them against the state, and [`fsx::put`] re-checks size and mtime at the last
//! moment), or they go to the trash.

use crate::Using;
use crate::fsx::{self, Expect};
use crate::merge::{self, Merged};
use crate::scan::{self, Selection};
use crate::state::{ConflictRow, Row};
use crate::transfer::{self, Job, Sources, Totals};
use crate::trash::Batch;
use crate::workspace::{Entry, ScanOpts, Workspace, need_paths};
use ambar_core::model::*;
use ambar_core::paths;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

/// A file to download and put in place.
pub(crate) struct Place {
    pub path: String,
    pub manifest: Manifest,
    pub expect: Expect,
    /// Keep the replaced bytes in the trash (always, when `expect` is `Any`).
    pub trash_old: bool,
    /// Remove this path first (a case-only rename upstream).
    pub remove_first: Option<(String, Expect)>,
    /// Record the new file as synced at this revision; None: it is a local change.
    pub set_rev: Option<u64>,
}

#[derive(Default)]
pub(crate) struct Placed {
    pub done: Vec<String>,
    pub skipped: Vec<PathProblem>,
    pub downloaded: u64,
    pub reused: u64,
}

fn skip(path: &str, code: Code, message: impl Into<String>) -> PathProblem {
    PathProblem { path: path.to_string(), code, message: message.into() }
}

/// Paths from the server are validated like any other input: one that does not normalise to itself
/// (traversal, drive letters, `.ambar`, device names…) is never written.
fn checked_heads(files: Vec<FileHead>, sel: &Selection, report: &mut SyncReport) -> BTreeMap<String, FileHead> {
    let mut heads = BTreeMap::new();
    for f in files {
        match paths::normalize(&f.path) {
            Ok(n) if n == f.path => {
                let k = paths::key(&f.path);
                if sel.matches(&k) {
                    heads.insert(k, f);
                }
            }
            _ => report.skipped.push(skip(
                &f.path.chars().filter(|c| !c.is_control()).take(300).collect::<String>(),
                Code::Invalid,
                "the server sent an unusable path; nothing was written for it",
            )),
        }
    }
    heads
}

impl Workspace {
    pub(crate) fn place_all(&self, places: &[Place], sources: &Sources, batch: &Mutex<Batch<'_>>) -> Result<Placed> {
        if places.is_empty() {
            return Ok(Placed::default());
        }
        let rules = self.lock_rules();
        let held = self.st().held()?;
        let jobs: Vec<Job> = places
            .iter()
            .map(|p| Job { manifest: p.manifest.clone(), readonly: rules.lockable(&p.path) && !held.contains_key(&paths::key(&p.path)) })
            .collect();
        let dirs = fsx::Dirs::default();
        let out = Mutex::new(Placed::default());
        let totals = Totals::default();
        let written = std::sync::atomic::AtomicU64::new(0);
        // Each group arrives written and fsynced; its files are put in place in parallel (distinct
        // paths), then recorded in one transaction. A kill before the commit leaves files that the
        // next sync finds identical and adopts.
        let apply = |staged: transfer::Staged| {
            let placed: Vec<(usize, PathBuf, Result<Option<Row>, PathProblem>)> = transfer::io_pool().install(|| {
                use rayon::prelude::*;
                staged
                    .into_par_iter()
                    .map(|f| {
                        let r = self.place_one(&places[f.index], &f, &rules, &dirs, batch);
                        (f.index, f.path, r)
                    })
                    .collect()
            });
            #[cfg(unix)]
            {
                let dirs: HashSet<PathBuf> = placed
                    .iter()
                    .filter(|(_, _, r)| r.is_ok())
                    .filter_map(|(i, _, _)| self.disk(&places[*i].path).parent().map(PathBuf::from))
                    .collect();
                transfer::io_pool().install(|| {
                    use rayon::prelude::*;
                    dirs.par_iter().for_each(|d| fsx::fsync_dir(d));
                });
            }
            let n = written.fetch_add(placed.len() as u64, std::sync::atomic::Ordering::Relaxed) + placed.len() as u64;
            self.ctx.progress.update("write", n, places.len() as u64);
            let rows: Vec<&Row> = placed.iter().filter_map(|(_, _, r)| r.as_ref().ok().and_then(Option::as_ref)).collect();
            let rec = if rows.is_empty() {
                Ok(())
            } else {
                self.st().tx(|s| {
                    for r in &rows {
                        s.put_row(r)?;
                        s.del_hash(&paths::key(&r.path))?;
                    }
                    Ok(())
                })
            };
            let mut o = out.lock().unwrap();
            for (i, file, r) in placed {
                let path = places[i].path.clone();
                match (r, &rec) {
                    (Ok(_), Ok(())) => o.done.push(path),
                    (Ok(_), Err(e)) => o.skipped.push(skip(&path, e.code, e.message.clone())),
                    (Err(p), _) => {
                        fsx::discard(&file);
                        o.skipped.push(p);
                    }
                }
            }
        };
        let r = transfer::download(self.remote()?, self.pid(), &self.tmp, &jobs, sources, &*self.ctx.progress, &totals, &apply);
        let mut o = out.into_inner().unwrap();
        o.downloaded = totals.downloaded.load(std::sync::atomic::Ordering::Relaxed);
        o.reused = totals.reused.load(std::sync::atomic::Ordering::Relaxed);
        r?;
        Ok(o)
    }

    /// Puts one downloaded file (mode already set) in place and returns its row (None if it is a
    /// local change, not a synced revision). What it replaces goes to the trash or away, as the place
    /// says.
    fn place_one(
        &self,
        pl: &Place,
        f: &transfer::StagedFile,
        rules: &ambar_core::rules::LockRules,
        dirs: &fsx::Dirs,
        batch: &Mutex<Batch<'_>>,
    ) -> Result<Option<Row>, PathProblem> {
        let trash = pl.trash_old || matches!(pl.expect, Expect::Any);
        let dispose = |rel: &str, aside: PathBuf| -> Result<(), PathProblem> {
            if trash {
                batch.lock().unwrap().put(rel, &aside).map_err(|e| fsx::io_problem(rel, &e))
            } else {
                fsx::discard(&aside);
                Ok(())
            }
        };
        if let Some((old, exp)) = &pl.remove_first
            && let Some(a) = fsx::put_in(&self.root, &self.tmp, old, None, exp, Some(dirs))?
        {
            dispose(old, a)?;
        }
        if let Some(a) = fsx::put_in(&self.root, &self.tmp, &pl.path, Some(&f.path), &pl.expect, Some(dirs))? {
            dispose(&pl.path, a)?;
        }
        let Some(rev) = pl.set_rev else { return Ok(None) };
        Ok(Some(Row {
            path: pl.path.clone(),
            rev,
            file_id: pl.manifest.file_id.clone(),
            size: f.size,
            mtime_ns: f.mtime_ns,
            lockable: rules.lockable(&pl.path),
            seen_ns: f.seen_ns,
        }))
    }

    pub(crate) fn write_tmp(&self, bytes: &[u8]) -> Result<PathBuf> {
        let p = self.tmp.join(format!("w-{}", fsx::rand_hex(8)));
        let mut f = fs::File::create(&p)?;
        std::io::Write::write_all(&mut f, bytes)?;
        f.sync_all()?;
        Ok(p)
    }

    pub fn sync(&self, paths_: &[String], to: Option<u64>) -> Result<SyncReport> {
        let _l = self.lock()?;
        let sel = self.selection(paths_)?;
        self.sync_sel(&sel, to)
    }

    /// Sync with the workspace lock held.
    pub(crate) fn sync_sel(&self, sel: &Selection, to: Option<u64>) -> Result<SyncReport> {
        let remote = self.remote()?.clone();
        self.refresh_project()?;
        let (synced_to, max_rev, rows) = {
            let st = self.st();
            (st.synced_to()?, st.max_rev()?, st.rows()?)
        };
        let head = remote.poll(self.pid())?.head;
        let target = to.unwrap_or(head);
        if target > head {
            return Err(AmbarError::invalid(format!("Change {target} does not exist yet; the latest is {head}.")));
        }
        // Going back, or files here newer than the target: compare against the whole tree.
        let full = target < synced_to || max_rev > target;
        let tree = remote.tree(self.pid(), if full { 0 } else { synced_to }, Some(target))?;
        let mut report = SyncReport::default();
        let mut heads = checked_heads(tree.files, sel, &mut report);
        if full {
            for (k, r) in &rows {
                if sel.matches(k) && !heads.contains_key(k) {
                    heads.insert(k.clone(), FileHead { path: r.path.clone(), rev: target, deleted: true, file_id: String::new(), size: 0 });
                }
            }
        }
        if !sel.is_all() {
            let universe: Vec<&str> = heads.keys().chain(rows.keys()).map(String::as_str).collect();
            let unmatched: Vec<String> = sel
                .unmatched(universe.iter().copied())
                .into_iter()
                .filter(|a| !self.one_path(a).is_ok_and(|p| self.disk(&p).exists()))
                .collect();
            if !unmatched.is_empty() {
                return Err(scan::not_found(unmatched));
            }
        }
        self.apply_heads(heads.into_values().collect(), &mut report)?;
        // Invariant: synced_to = S means every path here is at its revision as of S or newer, unless
        // the difference is a local change or a recorded conflict. Taking some paths back keeps it
        // only by lowering S; the next sync then compares from there and brings them forward.
        let st = self.st();
        let all_done = sel.is_all() && report.skipped.is_empty();
        if all_done || (!sel.is_all() && target < st.synced_to()?) {
            st.set_synced_to(target)?;
        }
        report.synced_to = st.synced_to()?;
        Ok(report)
    }

    /// Applies a tree as if a server had sent it, path checks included. For tests of what a
    /// malicious server can do.
    #[doc(hidden)]
    pub fn apply_tree_for_test(&self, files: Vec<FileHead>) -> Result<SyncReport> {
        let _l = self.lock()?;
        let mut report = SyncReport::default();
        let heads = checked_heads(files, &Selection::all(), &mut report);
        self.apply_heads(heads.into_values().collect(), &mut report)?;
        Ok(report)
    }

    /// Brings the given files to the given heads.
    fn apply_heads(&self, heads: Vec<FileHead>, report: &mut SyncReport) -> Result<()> {
        if heads.is_empty() {
            return Ok(());
        }
        let list: Vec<String> = heads.iter().map(|h| h.path.clone()).collect();
        let scan = self.scan(&Selection::exact(&list), ScanOpts { manifests: true, ignored_too: true }, true)?;
        let by_key: HashMap<String, Entry> = scan.entries.into_iter().map(|e| (e.key.clone(), e)).collect();
        let rules = self.lock_rules();
        let mut set_rows: Vec<Row> = Vec::new();
        let mut drop_rows: Vec<String> = Vec::new();
        let mut conflicts: Vec<ConflictRow> = Vec::new();
        let mut deletes: Vec<(String, Expect)> = Vec::new();
        let mut merges: Vec<(FileHead, Entry)> = Vec::new();
        // Head, expectation at its place, and the old place of a moved file to clear first.
        type Planned = (FileHead, Expect, Option<(String, Expect)>);
        let mut places: Vec<Planned> = Vec::new();
        let mut reuse: Vec<(PathBuf, String)> = Vec::new();
        for h in heads {
            let k = paths::key(&h.path);
            let e = by_key.get(&k);
            let row = e.and_then(|e| e.row.clone());
            let disk = e.and_then(|e| e.disk.clone());
            let unchanged = e.is_none_or(|e| e.state == FileState::Unchanged);
            // Unreadable here (open in another program): decide nothing; a later sync retries.
            if let Some(p) = e.and_then(|e| e.read_error.clone()) {
                report.skipped.push(p);
                continue;
            }
            if let Some(c) = e.and_then(|e| e.conflict.as_ref()) {
                if c.theirs_rev != h.rev {
                    report.skipped.push(skip(
                        &c.path,
                        Code::Conflicts,
                        format!("has an unresolved conflict; run `ambar resolve {} --using mine|theirs|merged`, then sync again", c.path),
                    ));
                }
                continue;
            }
            let base = |r: &Row| ConflictRow {
                path: h.path.clone(),
                base_rev: r.rev,
                base_id: r.file_id.clone(),
                theirs_rev: h.rev,
                theirs_id: if h.deleted { String::new() } else { h.file_id.clone() },
                mine: String::new(),
            };
            if h.deleted {
                match (&row, &disk) {
                    (None, _) => {}
                    (Some(_), None) => drop_rows.push(k),
                    (Some(_), Some(d)) if unchanged => deletes.push((d.path.clone(), Expect::Stat { size: d.size, mtime_ns: d.mtime_ns })),
                    (Some(r), Some(_)) => conflicts.push(base(r)),
                }
                continue;
            }
            let local_id = e.and_then(|e| e.local_id().map(str::to_string));
            if let (Some(d), Some(id)) = (&disk, &local_id)
                && *id == h.file_id
                && d.path == h.path
            {
                // Already here (identical file, or a run that was interrupted after writing it).
                if row.as_ref().is_none_or(|r| r.rev != h.rev || r.file_id != h.file_id) {
                    set_rows.push(Row {
                        path: h.path.clone(),
                        rev: h.rev,
                        file_id: h.file_id.clone(),
                        size: d.size,
                        mtime_ns: d.mtime_ns,
                        lockable: rules.lockable(&h.path),
                        seen_ns: e.map(|e| e.seen_ns).unwrap_or(0),
                    });
                }
                continue;
            }
            match (&row, &disk) {
                (None, None) => places.push((h, Expect::Absent, None)),
                (None, Some(_)) => merges.push((h, e.unwrap().clone())),
                // Deleted here, changed there.
                (Some(r), None) => conflicts.push(base(r)),
                (Some(r), Some(d)) if unchanged || (d.path != h.path && local_id.as_deref() == Some(r.file_id.as_str())) => {
                    reuse.push((self.disk(&d.path), r.file_id.clone()));
                    let stat = Expect::Stat { size: d.size, mtime_ns: d.mtime_ns };
                    if d.path != h.path {
                        places.push((h, Expect::Absent, Some((d.path.clone(), stat))));
                    } else {
                        places.push((h, stat, None));
                    }
                }
                (Some(_), Some(_)) => merges.push((h, e.unwrap().clone())),
            }
        }

        // State-only changes first, in one transaction.
        {
            let st = self.st();
            st.tx(|s| {
                for r in &set_rows {
                    s.put_row(r)?;
                    s.del_hash(&paths::key(&r.path))?;
                }
                for k in &drop_rows {
                    s.del_row(k)?;
                }
                for c in &conflicts {
                    s.put_conflict(c)?;
                }
                Ok(())
            })?;
        }
        report.updated += set_rows.len() as u64;
        report.conflicts.extend(conflicts.iter().map(|c| c.path.clone()));

        for (path, expect) in deletes {
            match fsx::put(&self.root, &self.tmp, &path, None, &expect) {
                Ok(old) => {
                    if let Some(a) = old {
                        fsx::discard(&a);
                    }
                    fsx::prune_empty_parents(&self.root, &path);
                    self.st().del_row(&paths::key(&path))?;
                    report.deleted += 1;
                }
                Err(p) => report.skipped.push(p),
            }
        }

        let mut ids: Vec<String> = places.iter().map(|p| p.0.file_id.clone()).collect();
        ids.extend(reuse.iter().map(|r| r.1.clone()));
        for (h, e) in &merges {
            ids.push(h.file_id.clone());
            if let Some(r) = &e.row {
                ids.push(r.file_id.clone());
            }
        }
        let ms = self.manifests(&ids)?;
        let batch = Mutex::new(self.trash_dir.begin("sync"));

        for (h, e) in merges {
            self.merge_one(&h, &e, &ms, &batch, report)?;
        }

        let mut sources = Sources::default();
        for (file, id) in &reuse {
            if let Some(m) = ms.get(id) {
                sources.add(file.clone(), m);
            }
        }
        let places: Vec<Place> = places
            .into_iter()
            .map(|(h, expect, remove_first)| Place {
                path: h.path.clone(),
                manifest: ms[&h.file_id].clone(),
                expect,
                trash_old: false,
                remove_first,
                set_rev: Some(h.rev),
            })
            .collect();
        let placed = self.place_all(&places, &sources, &batch);
        batch.into_inner().unwrap().finish()?;
        let placed = placed?;
        report.updated += placed.done.len() as u64;
        report.skipped.extend(placed.skipped);
        report.downloaded_bytes += placed.downloaded;
        report.reused_bytes += placed.reused;
        Ok(())
    }

    /// A file changed both here and upstream (or untracked here and new upstream).
    fn merge_one(
        &self,
        h: &FileHead,
        e: &Entry,
        ms: &HashMap<String, Manifest>,
        batch: &Mutex<Batch<'_>>,
        report: &mut SyncReport,
    ) -> Result<()> {
        let d = e.disk.as_ref().expect("merge needs a local file");
        let lockable = self.lock_rules().lockable(&h.path) || e.row.as_ref().is_some_and(|r| r.lockable);
        let mut c = ConflictRow {
            path: h.path.clone(),
            base_rev: e.row.as_ref().map(|r| r.rev).unwrap_or(0),
            base_id: e.row.as_ref().map(|r| r.file_id.clone()).unwrap_or_default(),
            theirs_rev: h.rev,
            theirs_id: h.file_id.clone(),
            mine: String::new(),
        };
        let small = d.size as usize <= merge::MAX_TEXT && h.size as usize <= merge::MAX_TEXT;
        let conflict = |c: &ConflictRow, report: &mut SyncReport| -> Result<()> {
            self.st().put_conflict(c)?;
            report.conflicts.push(c.path.clone());
            Ok(())
        };
        if lockable || !small {
            return conflict(&c, report);
        }
        let mine = match fs::read(self.disk(&d.path)) {
            Ok(b) if b.len() as u64 == d.size => b,
            Ok(_) => {
                report.skipped.push(skip(&d.path, Code::FileChanged, "it changed while Ambar was working; run sync again"));
                return Ok(());
            }
            Err(err) => {
                report.skipped.push(fsx::io_problem(&d.path, &err));
                return Ok(());
            }
        };
        let theirs = self.fetch(&ms[&h.file_id])?;
        let base = match e.row.as_ref() {
            Some(r) => self.fetch(&ms[&r.file_id])?,
            None => Vec::new(),
        };
        if !merge::is_text(&mine) || !merge::is_text(&theirs) || !merge::is_text(&base) {
            return conflict(&c, report);
        }
        let expect = Expect::Stat { size: d.size, mtime_ns: d.mtime_ns };
        let (bytes, clean) = match merge::merge3(&base, &mine, &theirs) {
            Merged::Clean(b) => (b, true),
            Merged::Conflict(b) => (b, false),
        };
        let k = paths::key(&h.path);
        let saved = self.dot.join("conflicts");
        if !clean {
            // Mine is saved and the conflict recorded before the file is touched: killed from here
            // on, the conflict stands and mine is both saved and still on disk.
            fs::create_dir_all(&saved)?;
            c.mine = fsx::rand_hex(12);
            fsx::write_atomic(&saved.join(&c.mine), &mine)?;
            self.st().put_conflict(&c)?;
        }
        let undo = |c: &ConflictRow| -> Result<()> {
            if !clean {
                self.st().del_conflict(&k)?;
                let _ = fs::remove_file(saved.join(&c.mine));
            }
            Ok(())
        };
        let tmp = self.write_tmp(&bytes)?;
        // Size, mtime and time of the merged file while it is still only ours.
        let tm = fs::metadata(&tmp)?;
        let tseen = fsx::now_ns();
        let old = match fsx::put(&self.root, &self.tmp, &h.path, Some(&tmp), &expect) {
            Ok(old) => old,
            Err(p) => {
                let _ = fs::remove_file(&tmp);
                undo(&c)?;
                report.skipped.push(p);
                return Ok(());
            }
        };
        // Renamed upstream by case only, on a case-sensitive disk: mine is still under its old name.
        let old = match old {
            None if d.path != h.path => match fsx::put(&self.root, &self.tmp, &d.path, None, &expect) {
                Ok(a) => a,
                Err(p) => {
                    report.skipped.push(p);
                    None
                }
            },
            o => o,
        };
        if clean {
            if let Some(a) = old {
                batch.lock().unwrap().put(&h.path, &a)?;
            }
            // The merge may equal theirs exactly (my edit was already upstream).
            let exact = bytes.len() as u64 == h.size && bytes == theirs;
            let row = Row {
                path: h.path.clone(),
                rev: h.rev,
                file_id: h.file_id.clone(),
                size: if exact { tm.len() } else { h.size },
                mtime_ns: if exact { fsx::mtime_ns(&tm) } else { -1 },
                lockable: false,
                seen_ns: tseen,
            };
            let st = self.st();
            st.put_row(&row)?;
            st.del_hash(&k)?;
            report.merged.push(h.path.clone());
        } else {
            // Normally the same bytes as the saved copy; anything else goes to the trash.
            if let Some(a) = old {
                if fs::read(&a).is_ok_and(|b| b == mine) {
                    fsx::discard(&a);
                } else {
                    batch.lock().unwrap().put(&h.path, &a)?;
                }
            }
            report.conflicts.push(h.path.clone());
        }
        Ok(())
    }

    /// Restores the synced revision of each path; local bytes go to the trash; locks are released.
    pub fn revert(&self, paths_: &[String]) -> Result<RevertReport> {
        need_paths("revert", paths_)?;
        let _l = self.lock()?;
        let sel = self.selection(paths_)?;
        let mut entries = self.scan(&sel, ScanOpts::default(), true)?.entries;
        let held = self.st().held()?;
        let unmatched = sel.unmatched(entries.iter().map(|e| e.key.as_str()).chain(held.keys().map(String::as_str)));
        if !unmatched.is_empty() {
            return Err(scan::not_found(unmatched));
        }
        // Reverting the new side of a move restores the old side too.
        let extra: Vec<String> =
            entries.iter().filter_map(|e| e.moved_from.clone()).filter(|f| !entries.iter().any(|x| x.key == paths::key(f))).collect();
        if !extra.is_empty() {
            entries.extend(self.scan(&Selection::exact(&extra), ScanOpts::default(), true)?.entries);
        }
        let batch = Mutex::new(self.trash_dir.begin("revert"));
        let mut report = RevertReport::default();
        let mut restore: Vec<(Entry, Row)> = Vec::new();
        for e in &entries {
            if !e.changed() {
                continue;
            }
            // A conflict's synced side is theirs: synced_to already counts it, so revert goes there,
            // not back to the old base (which no later sync would undo).
            let target = match &e.conflict {
                Some(c) if c.theirs_id.is_empty() => None,
                Some(c) => Some(Row {
                    path: c.path.clone(),
                    rev: c.theirs_rev,
                    file_id: c.theirs_id.clone(),
                    size: 0,
                    mtime_ns: -1,
                    lockable: false,
                    seen_ns: 0,
                }),
                None => e.row.clone(),
            };
            match &target {
                None => {
                    if e.disk.is_some() {
                        match fsx::put(&self.root, &self.tmp, &e.path, None, &Expect::Any) {
                            Ok(Some(a)) => {
                                batch.lock().unwrap().put(&e.path, &a)?;
                                fsx::prune_empty_parents(&self.root, &e.path);
                                report.done.push(e.path.clone());
                            }
                            Ok(None) => report.done.push(e.path.clone()),
                            Err(p) => {
                                report.skipped.push(p);
                                continue;
                            }
                        }
                    }
                    self.clear_conflict(e, &batch)?;
                    self.st().del_hash(&e.key)?;
                    self.st().del_row(&e.key)?;
                }
                Some(r) => restore.push((e.clone(), r.clone())),
            }
        }
        let ms = self.manifests(&restore.iter().map(|(_, r)| r.file_id.clone()).collect::<Vec<_>>())?;
        let places: Vec<Place> = restore
            .iter()
            .map(|(e, r)| Place {
                path: r.path.clone(),
                manifest: ms[&r.file_id].clone(),
                expect: Expect::Any,
                trash_old: true,
                remove_first: e.disk.as_ref().filter(|d| d.path != r.path).map(|d| (d.path.clone(), Expect::Any)),
                set_rev: Some(r.rev),
            })
            .collect();
        let placed = self.place_all(&places, &Sources::default(), &batch);
        let placed = match placed {
            Ok(p) => p,
            Err(err) => {
                batch.into_inner().unwrap().finish()?;
                return Err(err);
            }
        };
        let done: HashSet<String> = placed.done.iter().map(|p| paths::key(p)).collect();
        for (e, _) in &restore {
            if done.contains(&e.key) {
                self.clear_conflict(e, &batch)?;
            }
        }
        report.done.extend(placed.done);
        report.skipped.extend(placed.skipped);
        // Release locks held here on the reverted paths, except where the revert did not happen.
        let not_done: HashSet<String> = report.skipped.iter().map(|p| paths::key(&p.path)).collect();
        let release: Vec<String> = held
            .iter()
            .filter(|(k, _)| (sel.matches(k) || entries.iter().any(|e| &e.key == *k)) && !not_done.contains(*k))
            .map(|(_, p)| p.clone())
            .collect();
        if !release.is_empty() {
            match self
                .remote()?
                .unlock(self.pid(), &UnlockRequest { workspace: self.meta.id.clone(), paths: release.clone(), force: false })
            {
                Ok(reply) => {
                    let rules = self.lock_rules();
                    let st = self.st();
                    for p in self.granted(&release, reply.granted) {
                        st.set_held(&p, false)?;
                        self.fix_mode(&p, rules.lockable(&p), false);
                    }
                }
                Err(err) if err.code == Code::Offline && places.is_empty() => {}
                Err(err) => {
                    report.trash = batch.into_inner().unwrap().finish()?;
                    return Err(err);
                }
            }
        }
        report.trash = batch.into_inner().unwrap().finish()?;
        Ok(report)
    }

    fn clear_conflict(&self, e: &Entry, batch: &Mutex<Batch<'_>>) -> Result<()> {
        if let Some(c) = &e.conflict {
            self.drop_conflict(c, batch)?;
        }
        Ok(())
    }

    /// Removes a conflict row; my saved version, if any, goes to the trash.
    fn drop_conflict(&self, c: &ConflictRow, batch: &Mutex<Batch<'_>>) -> Result<()> {
        if !c.mine.is_empty() {
            let f = self.dot.join("conflicts").join(&c.mine);
            if f.exists() {
                batch.lock().unwrap().put(&c.path, &f)?;
            }
        }
        self.st().del_conflict(&paths::key(&c.path))
    }

    pub fn resolve(&self, paths_: &[String], using: Using) -> Result<RevertReport> {
        need_paths("resolve", paths_)?;
        let _l = self.lock()?;
        let sel = self.selection(paths_)?;
        let all = self.st().conflicts()?;
        let targets: Vec<ConflictRow> = all.into_iter().filter(|(k, _)| sel.matches(k)).map(|(_, c)| c).collect();
        let unmatched = sel.unmatched(targets.iter().map(|c| paths::key(&c.path)).collect::<Vec<_>>().iter().map(String::as_str));
        if !unmatched.is_empty() || targets.is_empty() {
            return Err(AmbarError::new(Code::NotFound, format!("No conflict matches {}.", unmatched.join(", ")))
                .hint("`ambar status` lists the files in conflict."));
        }
        let ms = self.manifests(&targets.iter().map(|c| c.theirs_id.clone()).collect::<Vec<_>>())?;
        let rows = self.st().rows()?;
        let rules = self.lock_rules();
        let batch = Mutex::new(self.trash_dir.begin("resolve"));
        let mut report = RevertReport::default();
        let mut places = Vec::new();
        let theirs_row = |c: &ConflictRow| Row {
            path: c.path.clone(),
            rev: c.theirs_rev,
            file_id: c.theirs_id.clone(),
            size: ms.get(&c.theirs_id).map(|m| m.size).unwrap_or(0),
            mtime_ns: -1,
            lockable: rules.lockable(&c.path),
            seen_ns: fsx::now_ns(),
        };
        // Keeps my bytes, now based on theirs.
        let rebase = |c: &ConflictRow| -> Result<()> {
            let st = self.st();
            let k = paths::key(&c.path);
            if c.theirs_id.is_empty() { st.del_row(&k) } else { st.put_row(&theirs_row(c)) }
        };
        for c in &targets {
            match using {
                Using::Mine => {
                    if !c.mine.is_empty() {
                        let saved = self.dot.join("conflicts").join(&c.mine);
                        match fsx::put(&self.root, &self.tmp, &c.path, Some(&saved), &Expect::Any) {
                            Ok(Some(markers)) => batch.lock().unwrap().put(&c.path, &markers)?,
                            Ok(None) => {}
                            Err(p) => {
                                report.skipped.push(p);
                                continue;
                            }
                        }
                    }
                    rebase(c)?;
                    self.st().del_conflict(&paths::key(&c.path))?;
                    report.done.push(c.path.clone());
                }
                Using::Merged => {
                    if let Ok(b) = fs::read(self.disk(&c.path))
                        && merge::has_markers(&b)
                    {
                        report.skipped.push(skip(
                            &c.path,
                            Code::Conflicts,
                            "it still contains conflict markers (<<<<<<< … >>>>>>>); finish editing it, or use --using mine or theirs",
                        ));
                        continue;
                    }
                    rebase(c)?;
                    self.drop_conflict(c, &batch)?;
                    report.done.push(c.path.clone());
                }
                Using::Theirs => {
                    if c.theirs_id.is_empty() {
                        match fsx::put(&self.root, &self.tmp, &c.path, None, &Expect::Any) {
                            Ok(old) => {
                                if let Some(a) = old {
                                    batch.lock().unwrap().put(&c.path, &a)?;
                                }
                                fsx::prune_empty_parents(&self.root, &c.path);
                                self.st().del_row(&paths::key(&c.path))?;
                                self.drop_conflict(c, &batch)?;
                                report.done.push(c.path.clone());
                            }
                            Err(p) => report.skipped.push(p),
                        }
                    } else {
                        // Renamed upstream by case only: my file may still have the old spelling.
                        let old = rows.get(&paths::key(&c.path)).map(|r| r.path.clone()).filter(|p| *p != c.path);
                        places.push(Place {
                            path: c.path.clone(),
                            manifest: ms[&c.theirs_id].clone(),
                            expect: Expect::Any,
                            trash_old: true,
                            remove_first: old.map(|p| (p, Expect::Any)),
                            set_rev: Some(c.theirs_rev),
                        });
                    }
                }
            }
        }
        let placed = self.place_all(&places, &Sources::default(), &batch);
        if let Ok(p) = &placed {
            let done: HashSet<String> = p.done.iter().map(|p| paths::key(p)).collect();
            for c in &targets {
                if done.contains(&paths::key(&c.path)) {
                    self.drop_conflict(c, &batch)?;
                }
            }
        }
        report.trash = batch.into_inner().unwrap().finish()?;
        let placed = placed?;
        report.done.extend(placed.done);
        report.skipped.extend(placed.skipped);
        let held = self.st().held()?;
        for c in &targets {
            self.fix_mode(&c.path, rules.lockable(&c.path), held.contains_key(&paths::key(&c.path)));
        }
        Ok(report)
    }

    /// Writes files as given (local changes, not synced revisions): a file whose content is already
    /// synced is replaced silently, anything else goes to the trash first.
    fn write_local(&self, op: &str, targets: Vec<(String, Option<Manifest>)>, entries: &HashMap<String, Entry>) -> Result<RevertReport> {
        let batch = Mutex::new(self.trash_dir.begin(op));
        let mut report = RevertReport::default();
        let mut places = Vec::new();
        for (path, m) in targets {
            let e = entries.get(&paths::key(&path));
            let local = e.and_then(|e| e.local_id());
            if local == m.as_ref().map(|m| m.file_id.as_str()) || (m.is_none() && e.is_none_or(|e| e.disk.is_none())) {
                continue;
            }
            let (expect, trash_old) = match e.and_then(|e| e.disk.as_ref().map(|d| (e, d))) {
                None => (Expect::Absent, false),
                Some((e, d)) if e.state == FileState::Unchanged => (Expect::Stat { size: d.size, mtime_ns: d.mtime_ns }, false),
                Some(_) => (Expect::Any, true),
            };
            match m {
                Some(m) => places.push(Place { path, manifest: m, expect, trash_old, remove_first: None, set_rev: None }),
                None => match fsx::put(&self.root, &self.tmp, &path, None, &expect) {
                    Ok(old) => {
                        if let Some(a) = old {
                            if trash_old {
                                batch.lock().unwrap().put(&path, &a)?;
                            } else {
                                fsx::discard(&a);
                            }
                        }
                        fsx::prune_empty_parents(&self.root, &path);
                        report.done.push(path);
                    }
                    Err(p) => report.skipped.push(p),
                },
            }
        }
        let placed = self.place_all(&places, &Sources::default(), &batch);
        report.trash = batch.into_inner().unwrap().finish()?;
        let placed = placed?;
        report.done.extend(placed.done);
        report.skipped.extend(placed.skipped);
        Ok(report)
    }

    /// Writes the project (or the paths) as of `change` into the workspace as ordinary local changes.
    pub fn rollback(&self, change: u64, paths_: &[String]) -> Result<RevertReport> {
        let _l = self.lock()?;
        let sel = self.selection(paths_)?;
        let remote = self.remote()?.clone();
        let head = remote.poll(self.pid())?.head;
        if change > head {
            return Err(AmbarError::invalid(format!("Change {change} does not exist yet; the latest is {head}.")));
        }
        let tree = remote.tree(self.pid(), 0, Some(change))?;
        let mut then: BTreeMap<String, FileHead> = BTreeMap::new();
        for f in tree.files {
            if paths::normalize(&f.path).is_ok_and(|n| n == f.path) && !f.deleted {
                let k = paths::key(&f.path);
                if sel.matches(&k) {
                    then.insert(k, f);
                }
            }
        }
        let entries: HashMap<String, Entry> = self
            .scan(&sel, ScanOpts { manifests: true, ..Default::default() }, true)?
            .entries
            .into_iter()
            .map(|e| (e.key.clone(), e))
            .collect();
        let unmatched = sel.unmatched(then.keys().chain(entries.keys()).map(String::as_str));
        if !unmatched.is_empty() {
            return Err(scan::not_found(unmatched));
        }
        let ms = self.manifests(&then.values().map(|h| h.file_id.clone()).collect::<Vec<_>>())?;
        let mut targets: Vec<(String, Option<Manifest>)> = then.values().map(|h| (h.path.clone(), Some(ms[&h.file_id].clone()))).collect();
        for (k, e) in &entries {
            if !then.contains_key(k) && e.disk.is_some() && e.row.is_some() {
                targets.push((e.path.clone(), None));
            }
        }
        self.write_local("rollback", targets, &entries)
    }

    pub fn unshelve(&self, id: i64) -> Result<RevertReport> {
        let _l = self.lock()?;
        let detail = self.remote()?.shelf(self.pid(), id)?;
        let mut bad = Vec::new();
        let mut targets = Vec::new();
        for f in detail.changed {
            if !paths::normalize(&f.path).is_ok_and(|n| n == f.path) {
                bad.push(skip(&f.path, Code::Invalid, "unusable path in the shelf; skipped"));
                continue;
            }
            match (f.op, f.manifest) {
                (FileOp::Delete, _) => targets.push((f.path, None)),
                (_, Some(m)) => {
                    ambar_core::chunk::check_manifest(&m).map_err(|e| AmbarError::new(Code::Corrupt, e.message))?;
                    targets.push((f.path, Some(m)));
                }
                (_, None) => bad.push(skip(&f.path, Code::Invalid, "no content in the shelf; skipped")),
            }
        }
        // Lockable files are checked out; those locked by someone else are left alone.
        let rules = self.lock_rules();
        let lockable: Vec<String> = targets.iter().map(|t| t.0.clone()).filter(|p| rules.lockable(p)).collect();
        if !lockable.is_empty() {
            let remote = self.remote()?;
            let heads: HashMap<String, u64> = remote
                .files(self.pid(), lockable.clone(), None)?
                .into_iter()
                .map(|h| (paths::key(&h.path), if h.deleted { 0 } else { h.rev }))
                .collect();
            let req = LockRequest {
                workspace: self.meta.id.clone(),
                device: fsx::hostname(),
                agent: self.ctx.agent.clone(),
                files: lockable
                    .iter()
                    .map(|p| LockFile { path: p.clone(), base_rev: heads.get(&paths::key(p)).copied().unwrap_or(0) })
                    .collect(),
            };
            let reply = remote.lock(self.pid(), &req)?;
            for p in &self.granted(&lockable, reply.granted.clone()) {
                self.st().set_held(p, true)?;
            }
            let refused: HashSet<String> =
                reply.denied.iter().filter(|d| matches!(d.code, Code::Locked | Code::Forbidden)).map(|d| paths::key(&d.path)).collect();
            targets.retain(|t| !refused.contains(&paths::key(&t.0)));
            bad.extend(reply.denied.into_iter().filter(|d| matches!(d.code, Code::Locked | Code::Forbidden)).map(|mut d| {
                d.message = format!("{}; not unshelved.", d.message.trim_end_matches('.'));
                d
            }));
        }
        let list: Vec<String> = targets.iter().map(|t| t.0.clone()).collect();
        let entries: HashMap<String, Entry> = self
            .scan(&Selection::exact(&list), ScanOpts { manifests: true, ignored_too: true }, true)?
            .entries
            .into_iter()
            .map(|e| (e.key.clone(), e))
            .collect();
        let mut r = self.write_local("unshelve", targets, &entries)?;
        r.skipped.extend(bad);
        Ok(r)
    }

    /// Copies files back from a trash entry; what they replace goes to a new trash entry.
    pub fn restore(&self, id: &str, paths_: &[String]) -> Result<RevertReport> {
        let _l = self.lock()?;
        let dir = self.trash_dir.entry_dir(id)?;
        let entry = self
            .trash_dir
            .list()?
            .into_iter()
            .find(|e| e.id == id)
            .ok_or_else(|| AmbarError::new(Code::NotFound, format!("No trash entry {id}.")))?;
        let names: HashSet<&str> = entry.files.iter().map(String::as_str).collect();
        // A second copy of a path in one entry is stored as `path.N`.
        let target_of = |f: &str| -> String {
            if let Some((base, n)) = f.rsplit_once('.')
                && n.chars().all(|c| c.is_ascii_digit())
                && names.contains(base)
            {
                return base.to_string();
            }
            f.to_string()
        };
        let sel = self.selection(paths_)?;
        let chosen: Vec<(&String, String)> =
            entry.files.iter().map(|f| (f, target_of(f))).filter(|(_, t)| sel.matches(&paths::key(t))).collect();
        let unmatched = sel.unmatched(chosen.iter().map(|(_, t)| paths::key(t)).collect::<Vec<_>>().iter().map(String::as_str));
        if !unmatched.is_empty() {
            return Err(scan::not_found(unmatched).hint(format!("`ambar trash` lists what entry {id} holds.")));
        }
        let rules = self.lock_rules();
        let held = self.st().held()?;
        let mut b = self.trash_dir.begin("restore");
        let mut report = RevertReport::default();
        for (f, target) in chosen {
            let Ok(target) = paths::normalize(&target) else { continue };
            let tmp = self.tmp.join(format!("r-{}", fsx::rand_hex(8)));
            fs::copy(paths::to_disk(&dir, f), &tmp)?;
            let _ = fsx::set_writable(&tmp, true);
            match fsx::put(&self.root, &self.tmp, &target, Some(&tmp), &Expect::Any) {
                Ok(old) => {
                    if let Some(a) = old {
                        b.put(&target, &a)?;
                    }
                    self.fix_mode(&target, rules.lockable(&target), held.contains_key(&paths::key(&target)));
                    report.done.push(target);
                }
                Err(p) => {
                    let _ = fs::remove_file(&tmp);
                    report.skipped.push(p);
                }
            }
        }
        report.trash = b.finish()?;
        Ok(report)
    }
}
