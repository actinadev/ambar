//! Submit and shelve: scan, upload what the server lacks, then one atomic request.

use crate::SubmitOpts;
use crate::fsx;
use crate::scan;
use crate::state::Row;
use crate::transfer::{self, Upload};
use crate::workspace::{Entry, ScanOpts, Workspace};
use ambar_core::model::*;
use ambar_core::paths;
use std::collections::HashSet;

pub(crate) struct Prepared {
    pub files: Vec<SubmitFile>,
    /// The entries behind `files`, in the same order.
    pub entries: Vec<Entry>,
    pub deletes: u64,
    pub notes: Vec<String>,
}

const MASS_DELETE_FILES: u64 = 50;

impl Workspace {
    /// Scans the selection and builds the file list of a submit or shelf. Refuses on conflicts.
    pub(crate) fn prepare(&self, args: &[String], op: &str) -> Result<Prepared> {
        let sel = self.selection(args)?;
        let scan = self.scan(&sel, ScanOpts { manifests: true, ..Default::default() }, true)?;
        let unmatched = sel.unmatched(scan.entries.iter().map(|e| e.key.as_str()));
        if !unmatched.is_empty() {
            return Err(scan::not_found(unmatched));
        }
        let conflicted: Vec<PathProblem> = scan
            .entries
            .iter()
            .filter(|e| e.state == FileState::Conflict)
            .map(|e| PathProblem { path: e.path.clone(), code: Code::Conflicts, message: "unresolved conflict".into() })
            .collect();
        if !conflicted.is_empty() {
            return Err(AmbarError::new(
                Code::Conflicts,
                match conflicted.len() {
                    1 => "1 file has an unresolved conflict.".to_string(),
                    n => format!("{n} files have unresolved conflicts."),
                },
            )
            .hint(format!("Resolve them first: `ambar resolve {} --using mine|theirs|merged`.", conflicted[0].path))
            .paths(conflicted));
        }
        let in_scope: HashSet<&str> = scan.entries.iter().map(|e| e.key.as_str()).collect();
        let meta = self.meta_warnings(&scan.entries);
        let mut prepared = Prepared { files: vec![], entries: vec![], deletes: 0, notes: scan.notes.clone() };
        let mut unreadable = Vec::new();
        for e in scan.entries.iter().filter(|e| e.changed()) {
            let f = match e.state {
                FileState::Deleted => {
                    prepared.deletes += 1;
                    SubmitFile {
                        path: e.path.clone(),
                        op: FileOp::Delete,
                        base_rev: e.row.as_ref().map(|r| r.rev).unwrap_or(0),
                        manifest: None,
                        moved_from: None,
                    }
                }
                FileState::Added | FileState::Moved | FileState::Modified => {
                    let Some(m) = e.manifest.clone() else {
                        unreadable.push(PathProblem { path: e.path.clone(), code: Code::FileInUse, message: "could not be read".into() });
                        continue;
                    };
                    let moved_from = e.moved_from.clone().filter(|f| in_scope.contains(paths::key(f).as_str()));
                    match &e.row {
                        Some(r) => {
                            SubmitFile { path: e.path.clone(), op: FileOp::Edit, base_rev: r.rev, manifest: Some(m), moved_from: None }
                        }
                        None => SubmitFile { path: e.path.clone(), op: FileOp::Add, base_rev: 0, manifest: Some(m), moved_from },
                    }
                }
                _ => continue,
            };
            if meta.contains(&e.key) {
                prepared.notes.push(format!(
                    "{}: its Unity .meta file (or the asset of this .meta) is not part of this {op}; Unity will regenerate GUIDs and break references",
                    e.path
                ));
            }
            prepared.files.push(f);
            prepared.entries.push(e.clone());
        }
        if !unreadable.is_empty() {
            let what = match unreadable.len() {
                1 => "1 changed file could not be read.".to_string(),
                n => format!("{n} changed files could not be read."),
            };
            return Err(AmbarError::new(Code::FileInUse, what)
                .hint("Close the program that has them open, then run the command again.")
                .paths(unreadable));
        }
        if prepared.files.is_empty() {
            return Err(AmbarError::new(Code::NothingToSubmit, "Nothing has changed here.")
                .hint("Edit or add files first; `ambar status` shows what Ambar sees."));
        }
        Ok(prepared)
    }

    /// Uploads, re-reading once if a file changes meanwhile.
    fn prepare_and_upload(&self, args: &[String], op: &str) -> Result<(Prepared, u64)> {
        let mut attempt = 0;
        loop {
            let p = self.prepare(args, op)?;
            let uploads: Vec<Upload> = p
                .files
                .iter()
                .filter_map(|f| f.manifest.as_ref().map(|m| Upload { path: &f.path, disk: self.disk(&f.path), manifest: m }))
                .collect();
            let r = transfer::upload(self.remote()?, self.pid(), &uploads, &*self.ctx.progress);
            match r {
                Ok(n) => return Ok((p, n)),
                Err(e) if e.code == Code::FileChanged && attempt == 0 => attempt += 1,
                Err(e) => return Err(e),
            }
        }
    }

    pub fn submit(&self, message: &str, paths_: &[String], opts: SubmitOpts) -> Result<SubmitReport> {
        if message.trim().is_empty() {
            return Err(AmbarError::invalid("A submit needs a message.").hint("ambar submit -m \"Describe the change\""));
        }
        let _l = self.lock()?;
        let (prepared, mut uploaded) = self.prepare_and_upload(paths_, "submit")?;
        let tracked = self.st().count()?;
        if prepared.deletes > MASS_DELETE_FILES && prepared.deletes * 5 > tracked && !opts.confirm_mass_delete {
            return Err(AmbarError::new(
                Code::MassDelete,
                format!("This submit would delete {} of the project's {tracked} files.", prepared.deletes),
            )
            .hint("If that is intended, run the submit again with --confirm-mass-delete; otherwise restore the files with `ambar revert <folder>`."));
        }
        // A retried submit (after a lost reply) reuses its nonce, so the server answers with the original change.
        let fingerprint = {
            let mut h = blake3::Hasher::new();
            h.update(message.as_bytes());
            h.update(&serde_json::to_vec(&prepared.files).map_err(AmbarError::internal)?);
            h.finalize().to_hex().to_string()
        };
        let pending = self.st().meta("pending_submit")?;
        let nonce = match pending.and_then(|v| v.split_once(' ').map(|(a, b)| (a.to_string(), b.to_string()))) {
            Some((fp, n)) if fp == fingerprint => n,
            _ => {
                let n = fsx::rand_hex(16);
                self.st().set_meta("pending_submit", &format!("{fingerprint} {n}"))?;
                n
            }
        };
        let req = SubmitRequest {
            workspace: self.meta.id.clone(),
            message: message.to_string(),
            files: prepared.files.clone(),
            agent: self.ctx.agent.clone(),
            keep_locks: opts.keep_locks,
            nonce,
        };
        let remote = self.remote()?.clone();
        let n = req.files.len() as u64;
        self.ctx.progress.update("submit", 0, n);
        let mut reply = remote.submit(self.pid(), &req);
        if matches!(&reply, Err(e) if e.code == Code::MissingChunks) {
            let uploads: Vec<Upload> = prepared
                .files
                .iter()
                .filter_map(|f| f.manifest.as_ref().map(|m| Upload { path: &f.path, disk: self.disk(&f.path), manifest: m }))
                .collect();
            uploaded += transfer::upload(&remote, self.pid(), &uploads, &*self.ctx.progress)?;
            reply = remote.submit(self.pid(), &req);
        }
        let change = reply
            .map_err(|mut e| {
                if e.hint.is_none() {
                    e.hint = match e.code {
                        Code::Outdated => Some("Others submitted newer versions: run `ambar sync`, then submit again.".into()),
                        Code::Locked => Some(
                            "Someone else holds the lock on these files: ask them to submit or unlock, or `ambar revert` yours.".into(),
                        ),
                        _ => None,
                    };
                }
                e
            })?
            .change;
        self.ctx.progress.update("submit", n, n);

        let rules = self.lock_rules();
        let st = self.st();
        let synced_to = st.synced_to()?;
        st.tx(|s| {
            for (f, e) in prepared.files.iter().zip(&prepared.entries) {
                let k = paths::key(&f.path);
                match (&f.manifest, &e.disk) {
                    (Some(m), Some(d)) => {
                        // The size and mtime the content was hashed at: a later edit shows as modified.
                        s.put_row(&Row {
                            path: f.path.clone(),
                            rev: change,
                            file_id: m.file_id.clone(),
                            size: d.size,
                            mtime_ns: d.mtime_ns,
                            lockable: rules.lockable(&f.path),
                            // When the uploaded content was read, not now: a same-size rewrite
                            // since then, within the mtime granularity, must stay detectable.
                            seen_ns: e.seen_ns,
                        })?;
                    }
                    _ => s.del_row(&k)?,
                }
                s.del_hash(&k)?;
                if !opts.keep_locks {
                    s.set_held(&f.path, false)?;
                }
            }
            s.del_meta("pending_submit")?;
            if synced_to + 1 == change {
                s.set_synced_to(change)?;
            }
            Ok(())
        })?;
        let held = st.held()?;
        drop(st);
        transfer::io_pool().install(|| {
            use rayon::prelude::*;
            prepared.files.par_iter().filter(|f| f.op != FileOp::Delete).for_each(|f| {
                self.fix_mode(&f.path, rules.lockable(&f.path), held.contains_key(&paths::key(&f.path)));
            });
        });
        for f in prepared.files.iter().filter(|f| f.op == FileOp::Delete) {
            fsx::prune_empty_parents(&self.root, &f.path);
        }
        Ok(SubmitReport {
            change,
            files: prepared.files.len() as u64,
            uploaded_bytes: uploaded,
            total_bytes: prepared.files.iter().filter_map(|f| f.manifest.as_ref()).map(|m| m.size).sum(),
            notes: prepared.notes,
        })
    }

    /// Parks the changes on the server; the workspace keeps them.
    pub fn shelve(&self, message: &str, paths_: &[String]) -> Result<ShelfInfo> {
        let _l = self.lock()?;
        let (prepared, _) = self.prepare_and_upload(paths_, "shelve")?;
        let req = ShelveRequest { message: message.to_string(), agent: self.ctx.agent.clone(), files: prepared.files };
        self.remote()?.shelve(self.pid(), &req)
    }
}
