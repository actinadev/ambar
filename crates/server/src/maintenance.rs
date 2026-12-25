//! Backup, verification and garbage collection of a data directory. These run in the host's own
//! process (or a separate `ambar` invocation), never on behalf of a remote user.

use crate::db::{self, SqlResult};
use crate::store::{self, ChunkRow, io_err, object_path};
use crate::{DB_FILE, SERVER_JSON, SMALL_FILE, Server, TLS_DIR, lock_data_dir, now, read_server_json};
use ambar_core::chunk::{self, ChunkId};
use ambar_core::model::{ChunkRef, MaintenanceReport};
use ambar_core::{AmbarError, Code, Result};
use rayon::prelude::*;
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Unreferenced chunks younger than this may belong to an upload whose submit is still to come.
const GRACE_SECS: i64 = 24 * 3600;
const MAX_PROBLEMS: usize = 1000;

#[derive(Default)]
struct Problems(Mutex<Vec<String>>, std::sync::atomic::AtomicUsize);

impl Problems {
    fn count(&self) -> usize {
        self.1.load(std::sync::atomic::Ordering::Relaxed)
    }
    fn add(&self, p: String) {
        let n = self.1.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if n < MAX_PROBLEMS {
            self.0.lock().unwrap_or_else(|e| e.into_inner()).push(p);
        }
    }
    fn into_vec(self) -> Vec<String> {
        let total = self.1.into_inner();
        let mut v = self.0.into_inner().unwrap_or_else(|e| e.into_inner());
        if total > v.len() {
            v.push(format!("… and {} more problems", total - v.len()));
        }
        v
    }
}

/// Held shared by backups and exclusively by gc, so gc never deletes what a backup is copying. A
/// file of its own: a running server holds `lock`, and backups must work beside it.
const MAINTENANCE_LOCK: &str = "maintenance.lock";

fn maintenance_lock(data: &Path, exclusive: bool) -> Result<File> {
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(data.join(MAINTENANCE_LOCK)).map_err(io_err)?;
    let r = if exclusive { f.try_lock() } else { f.try_lock_shared() };
    match r {
        Ok(()) => Ok(f),
        Err(std::fs::TryLockError::WouldBlock) if exclusive => {
            Err(AmbarError::new(Code::AlreadyExists, "A backup is reading this data directory.")
                .hint("Collect garbage once the backup is done."))
        }
        Err(std::fs::TryLockError::WouldBlock) => {
            Err(AmbarError::new(Code::AlreadyExists, "Garbage collection is running on this data directory.")
                .hint("Back up once it is done."))
        }
        Err(std::fs::TryLockError::Error(e)) => Err(io_err(e)),
    }
}

fn require_server(data: &Path) -> Result<()> {
    if Server::is_initialised(data) {
        Ok(())
    } else {
        Err(AmbarError::new(Code::NotFound, format!("{} does not hold an Ambar server.", data.display())))
    }
}

/// Absolute, with symlinks resolved as far as the path exists.
fn resolve(p: &Path) -> Result<PathBuf> {
    let abs = std::path::absolute(p).map_err(io_err)?;
    let mut existing = abs.as_path();
    let mut rest = Vec::new();
    while !existing.exists() {
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                existing = parent;
            }
            _ => break,
        }
    }
    let mut out = existing.canonicalize().map_err(io_err)?;
    out.extend(rest.iter().rev());
    Ok(out)
}

fn chunk_rows(c: &Connection) -> Result<Vec<ChunkRow>> {
    let mut st = c.prepare("SELECT id, stored_len, raw_len, small FROM chunks").sql()?;
    let mut out = Vec::new();
    for row in st.query_map([], store::chunk_row).sql()? {
        let (id, stored, raw, small) = row.sql()?;
        let id: ChunkId = id.try_into().map_err(|_| AmbarError::new(Code::Corrupt, "a chunk id in the database is damaged"))?;
        out.push((id, stored, raw, small));
    }
    Ok(out)
}

/// Splits rows into groups of about `bytes` stored bytes each.
fn groups<'a>(rows: &[&'a ChunkRow], bytes: usize) -> Vec<Vec<&'a ChunkRow>> {
    let mut out = vec![Vec::new()];
    let mut size = 0;
    for r in rows {
        if size + r.1 > bytes && !out.last().unwrap().is_empty() {
            out.push(Vec::new());
            size = 0;
        }
        size += r.1;
        out.last_mut().unwrap().push(*r);
    }
    out
}

/// Incremental backup into `to`, which becomes a data directory of its own. Safe while the server
/// runs: the database is snapshotted first, and chunk bytes never change once trusted.
///
/// Order: snapshot → small blobs the target lacks (into its small.db, in transactions) → big chunk
/// files it lacks (temporary file, fsync, rename) → keys and server.json → the database last.
/// Until that final rename the previous backup in `to` stays complete and usable: everything before
/// only adds bytes its database does not refer to, or repairs ones it does.
///
/// Anything that could not be copied (a full or failing backup disk, an unreadable source file)
/// ends the backup with an error before keys or database are touched. A chunk that is damaged on
/// the server is the exception: a good copy in the target is kept and is enough; without one the
/// chunk is lost whatever happens, so the backup goes ahead without it (holding the previous backup
/// back would save nothing and leave every later change unprotected) and lists it in `problems`.
///
/// A folder with the data of another server is refused: a backup replaces the database in it.
pub fn backup(data: &Path, to: &Path) -> Result<MaintenanceReport> {
    backup_to(data, to, false)
}

/// [`backup`] with nobody watching: only into a folder that already holds a backup of this server.
/// Anywhere else (the disk is not plugged in, or another one has its place) nothing is created.
pub fn backup_again(data: &Path, to: &Path) -> Result<MaintenanceReport> {
    backup_to(data, to, true)
}

fn backup_to(data: &Path, to: &Path, again: bool) -> Result<MaintenanceReport> {
    require_server(data)?;
    // Before anything is created or even locked there.
    check_target(data, to, again)?;
    let src = resolve(data)?;
    let dst = resolve(to)?;
    if dst.starts_with(&src) {
        return Err(AmbarError::invalid("The backup target cannot be inside the data directory."));
    }
    let _reading = maintenance_lock(&src, false)?;
    if !again {
        std::fs::create_dir_all(&dst).map_err(io_err)?;
    }
    // Keeps a server (or a second backup) off the target while it is being written.
    let _lock = lock_data_dir(&dst).map_err(|e| {
        if e.code == Code::AlreadyExists {
            AmbarError::new(Code::AlreadyExists, "The backup target is in use by another Ambar process.")
        } else {
            e
        }
    })?;
    // Again: before the lock, somebody else may have made theirs there.
    check_target(data, &dst, again)?;
    store::ensure_dirs(&dst)?;
    let snap = dst.join("tmp").join("ambar.db.new");
    let r = backup_into(&src, &dst, &snap);
    if r.is_err() {
        let _ = std::fs::remove_file(&snap);
    }
    r
}

/// Whether `to` may be written: new, or a backup of the server in `data`; `again`: only the latter.
fn check_target(data: &Path, to: &Path, again: bool) -> Result<()> {
    let is_there = |f: &str| match std::fs::symlink_metadata(to.join(f)) {
        Ok(_) => Ok(true),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => Ok(false),
        // Unknown is not "new": it may be somebody's data.
        Err(e) => Err(AmbarError::internal(format!("The backup folder {} cannot be read: {e}", to.display()))
            .hint("Check that the backup disk is connected, then try again.")),
    };
    if is_there(SERVER_JSON)? {
        let theirs = read_server_json(to).map_err(|e| {
            AmbarError::new(e.code, format!("It is not clear whose backup {} holds: its server.json cannot be read.", to.display()))
                .hint("Back up to a new folder.")
        })?;
        if theirs.id != read_server_json(data)?.id {
            return Err(AmbarError::new(
                Code::AlreadyExists,
                format!("{} holds the data of another Ambar server, {:?}. Nothing was changed there.", to.display(), theirs.name),
            )
            .hint("Back up to another folder."));
        }
        return Ok(());
    }
    // A backup writes server.json before the database, so this one was made by something else.
    if is_there(DB_FILE)? {
        return Err(AmbarError::new(
            Code::AlreadyExists,
            format!("{} holds a database of Ambar, but no server.json that says whose. Nothing was changed there.", to.display()),
        )
        .hint("Back up to another folder."));
    }
    if again {
        return Err(AmbarError::new(
            Code::NotFound,
            format!("There is no backup of this server in {}. Nothing was created there.", to.display()),
        )
        .hint("Connect the backup disk; the backup is tried again every hour. For a new disk, turn the daily backup on again."));
    }
    Ok(())
}

/// What a backup could not take from the source.
#[derive(Default)]
struct Shortfall {
    /// Could not be copied; the backup must not be installed.
    failed: Problems,
    disk_full: std::sync::atomic::AtomicBool,
    /// Damaged or missing on the server, with no good copy in the target.
    lost: Problems,
}

impl Shortfall {
    fn add(&self, id: &ChunkId, e: AmbarError) {
        if e.code == Code::Corrupt {
            self.lost.add(format!(
                "chunk {}: damaged or missing on the server, and no earlier backup holds it; the files using it cannot be restored (`ambar verify` lists them)",
                hex::encode(id)
            ));
        } else {
            self.disk_full.fetch_or(e.code == Code::DiskFull, Ordering::Relaxed);
            self.failed.add(format!("chunk {}: {}", hex::encode(id), e.message));
        }
    }
}

fn backup_into(src: &Path, dst: &Path, snap: &Path) -> Result<MaintenanceReport> {
    let _ = std::fs::remove_file(snap);
    {
        let c = db::connect(&src.join(DB_FILE))?;
        let target = snap.to_str().ok_or_else(|| AmbarError::invalid("The backup path must be valid Unicode."))?;
        c.execute("VACUUM INTO ?1", [target]).sql()?;
    }
    // Windows flushes only through a handle with write access.
    std::fs::OpenOptions::new().write(true).open(snap).and_then(|f| f.sync_all()).map_err(io_err)?;

    let rows = chunk_rows(&Connection::open(snap).sql()?)?;
    let short = Shortfall::default();
    let copied = AtomicU64::new(0);
    copy_small(src, dst, &rows, &short, &copied)?;
    let tmp = dst.join("tmp");
    rows.par_iter().filter(|r| !r.3).for_each(|(id, stored_len, ..)| {
        let dest = object_path(dst, id);
        if std::fs::metadata(&dest).is_ok_and(|m| m.is_file() && m.len() == *stored_len as u64) {
            return;
        }
        let r = store::read_object(src, id, *stored_len)
            .and_then(|bytes| chunk::open(id, &bytes).map(|_| bytes))
            .and_then(|bytes| store::write_synced(&tmp, &dest, &bytes, false));
        match r {
            Ok(()) => {
                copied.fetch_add(1, Ordering::Relaxed);
            }
            Err(e) => short.add(id, e),
        }
    });
    if cfg!(unix) {
        (0..=255u8).into_par_iter().try_for_each(|b| store::sync_dir(&store::objects(dst).join(hex::encode([b]))))?;
    }
    let Shortfall { failed, disk_full, lost } = short;
    if failed.count() > 0 {
        let n = failed.count();
        let list = failed.into_vec();
        let code = if disk_full.into_inner() { Code::DiskFull } else { Code::Internal };
        return Err(AmbarError::new(
            code,
            format!(
                "The backup is incomplete, so the previous backup in {} was left as it was. {n} chunks could not be copied: {}",
                dst.display(),
                list.iter().take(5).cloned().collect::<Vec<_>>().join("; ")
            ),
        )
        .hint("Fix the cause (for example free space on the backup disk), then run the backup again; it continues where it stopped."));
    }

    // Keys and server.json: staged in full, then renamed into place.
    std::fs::create_dir_all(dst.join(TLS_DIR)).map_err(io_err)?;
    let files = [
        (src.join(TLS_DIR).join("cert.pem"), dst.join(TLS_DIR).join("cert.pem"), false),
        (src.join(TLS_DIR).join("key.pem"), dst.join(TLS_DIR).join("key.pem"), true),
        (src.join(SERVER_JSON), dst.join(SERVER_JSON), false),
    ];
    let mut staged = Vec::new();
    for (i, (from, to, private)) in files.iter().enumerate() {
        let bytes = std::fs::read(from).map_err(io_err)?;
        let stage = tmp.join(format!("stage-{i}"));
        store::write_synced(&tmp, &stage, &bytes, *private)?;
        staged.push((stage, to));
    }
    for (stage, to) in &staged {
        store::retry(|| std::fs::rename(stage, to))?;
    }
    store::sync_dir(&dst.join(TLS_DIR))?;

    // A WAL left by someone who served from the old backup must not be replayed onto the new file.
    let old = dst.join(DB_FILE);
    if old.exists() {
        drop(db::connect(&old)?.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);"));
    }
    for ext in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(dst.join(format!("{DB_FILE}{ext}")));
    }
    std::fs::rename(snap, &old).map_err(io_err)?;
    store::sync_dir(dst)?;

    Ok(MaintenanceReport {
        chunks: rows.len() as u64,
        bytes: rows.iter().map(|r| r.1 as u64).sum(),
        copied: copied.into_inner(),
        removed: 0,
        problems: lost.into_vec(),
    })
}

/// Copies the small blobs `rows` need that the target's small.db lacks (or holds with the wrong
/// length), verified, in transactions of about 64 MiB.
fn copy_small(src: &Path, dst: &Path, rows: &[ChunkRow], short: &Shortfall, copied: &AtomicU64) -> Result<()> {
    let mut target = db::open_small_for_write(&dst.join(SMALL_FILE))?;
    let have: HashMap<ChunkId, usize> = {
        let mut st = target.prepare("SELECT id, length(data) FROM blobs").sql()?;
        let mut have = HashMap::new();
        for row in st.query_map([], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, i64>(1)?))).sql()? {
            let (id, len) = row.sql()?;
            if let Ok(id) = ChunkId::try_from(id) {
                have.insert(id, len as usize);
            }
        }
        have
    };
    let need: Vec<&ChunkRow> = rows.iter().filter(|r| r.3 && have.get(&r.0) != Some(&r.1)).collect();
    if need.is_empty() {
        return Ok(());
    }
    let source = db::connect_small(&src.join(SMALL_FILE))?;
    for group in groups(&need, chunk::MAX_BATCH) {
        let read: Vec<(ChunkId, Option<Vec<u8>>)> = {
            let tx = source.unchecked_transaction().sql()?;
            let mut q = tx.prepare_cached("SELECT data FROM blobs WHERE id = ?1").sql()?;
            let mut out = Vec::with_capacity(group.len());
            for r in &group {
                use rusqlite::OptionalExtension;
                let b = q.query_row([&r.0[..]], |row| row.get::<_, Vec<u8>>(0)).optional().sql()?;
                out.push((r.0, b.filter(|b| b.len() == r.1)));
            }
            out
        };
        let good: Vec<&(ChunkId, Option<Vec<u8>>)> = read
            .par_iter()
            .filter(|(id, b)| match b {
                Some(b) if chunk::open(id, b).is_ok() => true,
                _ => {
                    short.add(id, store::damaged(id));
                    false
                }
            })
            .collect();
        let tx = target.transaction().sql()?;
        {
            let mut ins = tx.prepare_cached("INSERT OR REPLACE INTO blobs (id, data) VALUES (?1, ?2)").sql()?;
            for (id, b) in &good {
                ins.execute(rusqlite::params![&id[..], b.as_deref().unwrap()]).sql()?;
            }
        }
        tx.commit().sql()?;
        copied.fetch_add(good.len() as u64, Ordering::Relaxed);
    }
    target.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").sql()?;
    Ok(())
}

/// Re-hashes every chunk, in parallel over both stores, and checks every manifest and file revision
/// against them.
pub fn verify(data: &Path) -> Result<MaintenanceReport> {
    require_server(data)?;
    let c = db::connect(&data.join(DB_FILE))?;
    let problems = Problems::default();
    let check: String = c.query_row("PRAGMA quick_check", [], |r| r.get(0)).sql()?;
    if check != "ok" {
        problems.add(format!("database: {check}"));
    }
    // One snapshot for every query below, also while the server writes.
    let c = c.unchecked_transaction().sql()?;
    let rows = chunk_rows(&c)?;
    let check_chunk = |id: &ChunkId, raw_len: usize, bytes: Result<Vec<u8>>| match bytes.and_then(|b| chunk::open(id, &b)) {
        Ok(raw) if raw.len() == raw_len => {}
        Ok(_) => problems.add(format!("chunk {}: wrong length", hex::encode(id))),
        Err(e) => problems.add(format!("chunk {}: {}", hex::encode(id), e.message)),
    };
    let small: Vec<&ChunkRow> = rows.iter().filter(|r| r.3).collect();
    let small_db = data.join(SMALL_FILE);
    rayon::join(
        || rows.par_iter().filter(|r| !r.3).for_each(|(id, stored, raw, _)| check_chunk(id, *raw, store::read_object(data, id, *stored))),
        || {
            // Each group reads in its own connection and transaction, then hashes what it read.
            groups(&small, 16 << 20).par_iter().for_each(|group| {
                let read = db::connect_small(&small_db).and_then(|c| {
                    let tx = c.unchecked_transaction().sql()?;
                    let mut q = tx.prepare("SELECT data FROM blobs WHERE id = ?1").sql()?;
                    group
                        .iter()
                        .map(|r| {
                            use rusqlite::OptionalExtension;
                            q.query_row([&r.0[..]], |row| row.get::<_, Vec<u8>>(0)).optional().sql()
                        })
                        .collect::<Result<Vec<_>>>()
                });
                match read {
                    Ok(blobs) => {
                        blobs.into_par_iter().zip(group.par_iter()).for_each(|(b, (id, stored, raw, _))| {
                            check_chunk(id, *raw, b.filter(|b| b.len() == *stored).ok_or_else(|| store::damaged(id)))
                        });
                    }
                    Err(e) => problems.add(format!("small.db: {}", e.message)),
                }
            })
        },
    );
    let trusted: HashMap<ChunkId, usize> = rows.iter().map(|r| (r.0, r.2)).collect();

    let mut st = c.prepare("SELECT file_id, size, chunks FROM manifests").sql()?;
    let mut manifests = HashSet::new();
    for row in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, Vec<u8>>(2)?))).sql()? {
        let (file_id, size, blob) = row.sql()?;
        let chunks = match db::decode_chunks(&blob) {
            Ok(c) => c,
            Err(e) => {
                problems.add(format!("file {file_id}: {}", e.message));
                continue;
            }
        };
        let refs: Vec<ChunkRef> = chunks.iter().map(|(id, len)| ChunkRef { id: hex::encode(id), len: *len }).collect();
        if chunk::file_id(&refs).ok().as_deref() != Some(file_id.as_str()) || refs.iter().map(|r| r.len as i64).sum::<i64>() != size {
            problems.add(format!("file {file_id}: its chunk list does not match its id"));
        }
        let missing = chunks.iter().filter(|(id, _)| !trusted.contains_key(id)).count();
        if missing > 0 {
            problems.add(format!("file {file_id}: {missing} chunks are missing"));
        }
        let wrong = chunks.iter().filter(|(id, len)| trusted.get(id).is_some_and(|raw| *raw != *len as usize)).count();
        if wrong > 0 {
            problems.add(format!("file {file_id}: {wrong} chunks have another length than the manifest says"));
        }
        manifests.insert(file_id);
    }
    for sql in
        ["SELECT DISTINCT file_id FROM revisions WHERE file_id != ''", "SELECT DISTINCT file_id FROM shelf_files WHERE file_id IS NOT NULL"]
    {
        let mut st = c.prepare(sql).sql()?;
        for id in st.query_map([], |r| r.get::<_, String>(0)).sql()? {
            let id = id.sql()?;
            if !manifests.contains(&id) {
                problems.add(format!("file {id}: referenced but its manifest is missing"));
            }
        }
    }
    Ok(MaintenanceReport {
        chunks: rows.len() as u64,
        bytes: rows.iter().map(|r| r.1 as u64).sum(),
        copied: 0,
        removed: 0,
        problems: problems.into_vec(),
    })
}

/// Removes manifests nothing refers to, chunks no manifest refers to (after a day of grace), blobs
/// in small.db and files in `objects/` that are not trusted chunks. Refuses while the server runs.
pub fn gc(data: &Path) -> Result<MaintenanceReport> {
    require_server(data)?;
    let _lock = lock_data_dir(data).map_err(|e| {
        if e.code == Code::AlreadyExists {
            AmbarError::new(Code::AlreadyExists, "The server is running; stop it before collecting garbage.")
        } else {
            e
        }
    })?;
    let _no_backup = maintenance_lock(data, true)?;
    let mut c = db::connect(&data.join(DB_FILE))?;
    let cutoff = now() - GRACE_SECS;
    // Rows go first and bytes after: a crash in between leaves strays, never a row without bytes.
    let doomed: Vec<ChunkId> = {
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).sql()?;
        tx.execute(
            "DELETE FROM manifests WHERE file_id NOT IN (SELECT file_id FROM revisions) \
             AND file_id NOT IN (SELECT file_id FROM shelf_files WHERE file_id IS NOT NULL)",
            [],
        )
        .sql()?;
        let mut keep = HashSet::new();
        {
            let mut st = tx.prepare("SELECT chunks FROM manifests").sql()?;
            for blob in st.query_map([], |r| r.get::<_, Vec<u8>>(0)).sql()? {
                keep.extend(db::decode_chunks(&blob.sql()?)?.into_iter().map(|(id, _)| id));
            }
        }
        let mut doomed = Vec::new();
        {
            let mut st = tx.prepare("SELECT id FROM chunks WHERE created < ?1").sql()?;
            for id in st.query_map([cutoff], |r| r.get::<_, Vec<u8>>(0)).sql()? {
                if let Ok(id) = ChunkId::try_from(id.sql()?)
                    && !keep.contains(&id)
                {
                    doomed.push(id);
                }
            }
            let mut del = tx.prepare("DELETE FROM chunks WHERE id = ?1").sql()?;
            for id in &doomed {
                del.execute([&id[..]]).sql()?;
            }
        }
        tx.commit().sql()?;
        doomed
    };
    let rows = chunk_rows(&c)?;
    let trusted_small: HashSet<ChunkId> = rows.iter().filter(|r| r.3).map(|r| r.0).collect();
    let trusted_files: HashSet<ChunkId> = rows.iter().filter(|r| !r.3).map(|r| r.0).collect();
    let mut removed = doomed.len() as u64;

    // small.db: everything without a row of its own (the doomed ones included) goes.
    {
        let mut s = db::open_small_for_write(&data.join(SMALL_FILE))?;
        let tx = s.transaction().sql()?;
        let mut strays = Vec::new();
        {
            let mut st = tx.prepare("SELECT id FROM blobs").sql()?;
            for id in st.query_map([], |r| r.get::<_, Vec<u8>>(0)).sql()? {
                let id = id.sql()?;
                if ChunkId::try_from(id.as_slice()).map_or(true, |id| !trusted_small.contains(&id)) {
                    strays.push(id);
                }
            }
            let mut del = tx.prepare("DELETE FROM blobs WHERE id = ?1").sql()?;
            for id in &strays {
                del.execute([id]).sql()?;
            }
        }
        tx.commit().sql()?;
        let doomed: HashSet<&ChunkId> = doomed.iter().collect();
        removed += strays.iter().filter(|id| ChunkId::try_from(id.as_slice()).map_or(true, |id| !doomed.contains(&id))).count() as u64;
        s.execute_batch("PRAGMA incremental_vacuum; PRAGMA wal_checkpoint(TRUNCATE);").sql()?;
    }

    // objects/: only trusted big chunks may stay; doomed files go with the strays.
    let problems = Problems::default();
    let doomed: HashSet<ChunkId> = doomed.into_iter().collect();
    for b in 0..=255u8 {
        let dir = store::objects(data).join(hex::encode([b]));
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let id = e.file_name().to_str().and_then(|n| chunk::parse_id(n).ok());
            if id.is_some_and(|id| trusted_files.contains(&id)) {
                continue;
            }
            match std::fs::remove_file(e.path()) {
                Ok(()) => removed += u64::from(!id.is_some_and(|id| doomed.contains(&id))),
                Err(err) => problems.add(format!("could not remove {}: {err}", e.path().display())),
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(data.join("tmp")) {
        for e in entries.flatten() {
            let _ = std::fs::remove_file(e.path());
        }
    }
    drop(c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);"));
    Ok(MaintenanceReport {
        chunks: rows.len() as u64,
        bytes: rows.iter().map(|r| r.1 as u64).sum(),
        copied: 0,
        removed,
        problems: problems.into_vec(),
    })
}
