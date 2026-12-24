//! Chunk files under `objects/` and durable file writes.

use crate::db::{Db, SqlResult};
use ambar_core::chunk::{self, ChunkId};
use ambar_core::{AmbarError, Code, Result};
use rayon::prelude::*;
use std::collections::HashSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub fn disk_full() -> AmbarError {
    AmbarError::new(Code::DiskFull, "The server's disk is full.").hint("Free some space on the server, then retry.")
}

/// File system errors never reach remote users verbatim (they may name host paths); see `api`.
pub fn io_err(e: io::Error) -> AmbarError {
    if e.kind() == io::ErrorKind::StorageFull {
        return disk_full();
    }
    AmbarError::internal(format!("storage error: {e}"))
}

pub fn objects(data: &Path) -> PathBuf {
    data.join("objects")
}

pub fn object_path(data: &Path, id: &ChunkId) -> PathBuf {
    let hex = hex::encode(id);
    objects(data).join(&hex[..2]).join(hex)
}

/// `objects/00` … `objects/ff` exist from the start, so writing a chunk never has to create (and make
/// durable) a directory.
pub fn ensure_dirs(data: &Path) -> Result<()> {
    for b in 0..=255u8 {
        std::fs::create_dir_all(objects(data).join(hex::encode([b]))).map_err(io_err)?;
    }
    std::fs::create_dir_all(data.join("tmp")).map_err(io_err)?;
    sync_dir(&objects(data))?;
    sync_dir(data)
}

/// Makes a rename or file creation in `dir` durable. Windows cannot open directories for flushing;
/// NTFS journals metadata, and the database commit that follows flushes the journal past it.
pub fn sync_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    std::fs::File::open(dir).and_then(|f| f.sync_all()).map_err(io_err)?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Writes `bytes` to a temporary file in `tmp_dir`, fsyncs it and renames it to `dest`. The caller
/// syncs `dest`'s directory.
pub fn write_synced(tmp_dir: &Path, dest: &Path, bytes: &[u8], private: bool) -> Result<()> {
    let mut tmp = tempfile::Builder::new().prefix(".w-").tempfile_in(tmp_dir).map_err(io_err)?;
    #[cfg(unix)]
    if !private {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file().set_permissions(std::fs::Permissions::from_mode(0o644)).map_err(io_err)?;
    }
    #[cfg(not(unix))]
    let _ = private; // tempfile creates files 0600 on Unix; Windows uses the directory's ACL.
    tmp.write_all(bytes).map_err(io_err)?;
    tmp.as_file().sync_all().map_err(io_err)?;
    persist(tmp, dest)
}

/// Replaces `path` atomically and durably.
pub fn atomic_write(path: &Path, bytes: &[u8], private: bool) -> Result<()> {
    let dir = path.parent().ok_or_else(|| AmbarError::internal("path without parent"))?;
    write_synced(dir, path, bytes, private)?;
    sync_dir(dir)
}

/// On Windows a virus scanner or indexer may briefly hold a file we are about to write.
pub fn retry(mut f: impl FnMut() -> io::Result<()>) -> Result<()> {
    let mut tries = 0;
    loop {
        match f() {
            Ok(()) => return Ok(()),
            Err(e) if tries < 20 && e.kind() == io::ErrorKind::PermissionDenied => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(10 * tries));
            }
            Err(e) => return Err(io_err(e)),
        }
    }
}

fn persist(mut tmp: tempfile::NamedTempFile, dest: &Path) -> Result<()> {
    // On Windows a virus scanner or indexer may briefly hold the destination open.
    let mut tries = 0;
    loop {
        match tmp.persist(dest) {
            Ok(_) => return Ok(()),
            Err(e) if tries < 20 && e.error.kind() != io::ErrorKind::StorageFull => {
                tmp = e.file;
                tries += 1;
                std::thread::sleep(Duration::from_millis(10 * tries));
            }
            Err(e) => return Err(io_err(e.error)),
        }
    }
}

/// Chunks some request is writing right now. A second upload of the same chunk waits for the first
/// instead of racing it, so a chunk that became trusted is never rewritten.
#[derive(Default)]
pub struct InFlight(Mutex<HashSet<ChunkId>>);

struct Claims<'a> {
    set: &'a InFlight,
    ids: Vec<ChunkId>,
}

impl Drop for Claims<'_> {
    fn drop(&mut self) {
        let mut set = self.set.0.lock().unwrap_or_else(|e| e.into_inner());
        for id in &self.ids {
            set.remove(id);
        }
    }
}

/// Chunks whose stored form is at most this many bytes live in `small.db` instead of `objects/`: a
/// database transaction costs one fsync for a whole batch, a file costs one each.
pub const SMALL_MAX: usize = 128 * 1024;

/// Where chunk bytes live: `ambar.db` (the trust record), `small.db` and `objects/`.
#[derive(Clone, Copy)]
pub struct Stores<'a> {
    pub db: &'a Db,
    pub small: &'a Db,
    pub data: &'a Path,
}

/// Checks run in the same transaction as a write, e.g. that the caller's access still holds.
pub type Check<'a> = &'a (dyn Fn(&rusqlite::Connection) -> Result<()> + Sync);

/// Most bytes a stored chunk may take for `raw` bytes of content. zstd needs at most
/// `raw + raw/256 + 64` plus a frame header; anything far above that is padding (skippable frames)
/// that would cost disk and, on every download, memory.
pub fn max_stored(raw: usize) -> usize {
    raw + raw / 128 + 1024
}

/// Most bytes one `chunks/get` reply may hold: as much as one upload body.
pub const MAX_REPLY: usize = chunk::MAX_BATCH + (1 << 20);

/// Stores a frame body. Returns when every chunk in it is trusted. `check` runs before any byte is
/// written and again in the transaction that makes the chunks trusted.
pub fn put_chunks(st: Stores, inflight: &InFlight, body: &[u8], check: Check) -> Result<()> {
    let mut seen = HashSet::new();
    let mut pending: Vec<(ChunkId, &[u8])> = chunk::read_frames(body)?.into_iter().filter(|(id, _)| seen.insert(*id)).collect();
    let deadline = Instant::now() + Duration::from_secs(600);
    while !pending.is_empty() {
        let (mine, theirs): (Vec<_>, Vec<_>) = {
            let mut set = inflight.0.lock().unwrap_or_else(|e| e.into_inner());
            pending.into_iter().partition(|(id, _)| set.insert(*id))
        };
        let claims = Claims { set: inflight, ids: mine.iter().map(|(id, _)| *id).collect() };
        // Checked under the claim: a claimed chunk cannot become trusted behind our back.
        let new = untrusted(st.db, mine, check)?;
        store_new(st, &new, check)?;
        drop(claims);
        if theirs.is_empty() {
            break;
        }
        while theirs.iter().any(|(id, _)| inflight.0.lock().unwrap_or_else(|e| e.into_inner()).contains(id)) {
            if Instant::now() > deadline {
                return Err(AmbarError::internal("timed out waiting for a parallel upload"));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        pending = theirs;
    }
    Ok(())
}

fn untrusted<'a>(db: &Db, frames: Vec<(ChunkId, &'a [u8])>, check: Check) -> Result<Vec<(ChunkId, &'a [u8])>> {
    db.read(|c| {
        check(c)?;
        let mut st = c.prepare_cached("SELECT 1 FROM chunks WHERE id = ?1").sql()?;
        let mut out = Vec::new();
        for f in frames {
            if !st.exists([&f.0[..]]).sql()? {
                out.push(f);
            }
        }
        Ok(out)
    })
}

/// Durability without one fsync per chunk. Every chunk is verified (in parallel), then:
/// - small ones go into `small.db` in one transaction (one fsync of its WAL for the batch);
/// - big ones go through parallel passes over the batch: write `<id>.tmp` beside the final name,
///   fsync, rename into place, and on Unix fsync the directories. Writing everything before
///   fsyncing anything lets the OS flush in the background (~4x faster on NTFS than fsyncing each
///   file right after writing it).
///
/// Only when both are durable are the rows written to `ambar.db`, in one transaction: the row is what
/// makes a chunk trusted. A crash before that leaves stray blobs or files that nothing trusts: the
/// next upload of the same chunk replaces them and gc removes the rest. Claims (`InFlight`) keep two
/// requests from writing one chunk, and a trusted chunk is never written again.
fn store_new(st: Stores, frames: &[(ChunkId, &[u8])], check: Check) -> Result<()> {
    if frames.is_empty() {
        return Ok(());
    }
    let rows: Vec<(ChunkId, usize, usize)> = frames
        .par_iter()
        .map(|(id, stored)| {
            let raw = chunk::open(id, stored)
                .map_err(|_| AmbarError::invalid(format!("Chunk {} does not match its content.", hex::encode(id))))?;
            if stored.len() > max_stored(raw.len()) {
                return Err(AmbarError::invalid(format!(
                    "Chunk {} takes {} bytes for {} bytes of content; compress it without padding.",
                    hex::encode(id),
                    stored.len(),
                    raw.len()
                )));
            }
            Ok((*id, stored.len(), raw.len()))
        })
        .collect::<Result<_>>()?;
    let (small, big): (Vec<_>, Vec<_>) = frames.iter().partition(|(_, stored)| stored.len() <= SMALL_MAX);
    let (a, b) = rayon::join(|| put_small(st.small, &small), || put_files(st.data, &big));
    a.and(b)?;
    let now = crate::now();
    st.db.write(|tx| {
        check(tx)?;
        let mut ins = tx
            .prepare_cached("INSERT OR IGNORE INTO chunks (id, stored_len, raw_len, created, small) VALUES (?1, ?2, ?3, ?4, ?5)")
            .sql()?;
        for (id, stored, raw) in &rows {
            ins.execute(rusqlite::params![&id[..], *stored as i64, *raw as i64, now, *stored <= SMALL_MAX]).sql()?;
        }
        Ok(())
    })
}

fn put_small(small: &Db, frames: &[&(ChunkId, &[u8])]) -> Result<()> {
    if frames.is_empty() {
        return Ok(());
    }
    small.write(|tx| {
        // REPLACE: a blob without a row is a leftover of a crash and may hold anything.
        let mut ins = tx.prepare_cached("INSERT OR REPLACE INTO blobs (id, data) VALUES (?1, ?2)").sql()?;
        for (id, stored) in frames {
            ins.execute(rusqlite::params![&id[..], stored]).sql()?;
        }
        Ok(())
    })
}

fn put_files(data: &Path, frames: &[&(ChunkId, &[u8])]) -> Result<()> {
    if frames.is_empty() {
        return Ok(());
    }
    let tmp = |id: &ChunkId| object_path(data, id).with_extension("tmp");
    frames.par_iter().map(|(id, stored)| retry(|| std::fs::write(tmp(id), stored))).collect::<Result<()>>()?;
    // Reopened rather than kept open: a batch may hold more files than a process may have open.
    frames
        .par_iter()
        .map(|(id, _)| retry(|| std::fs::OpenOptions::new().write(true).open(tmp(id)).and_then(|f| f.sync_all())))
        .collect::<Result<()>>()?;
    frames.par_iter().map(|(id, _)| retry(|| std::fs::rename(tmp(id), object_path(data, id)))).collect::<Result<()>>()?;
    if cfg!(unix) {
        let dirs: HashSet<PathBuf> = frames.iter().map(|(id, _)| object_path(data, id).with_file_name("")).collect();
        dirs.par_iter().map(|d| sync_dir(d)).collect::<Result<()>>()?;
    }
    Ok(())
}

/// A trusted chunk: (id, stored length, raw length, in small.db).
pub type ChunkRow = (ChunkId, usize, usize, bool);

pub fn chunk_row(r: &rusqlite::Row) -> rusqlite::Result<(Vec<u8>, usize, usize, bool)> {
    Ok((r.get(0)?, r.get::<_, i64>(1)? as usize, r.get::<_, i64>(2)? as usize, r.get(3)?))
}

/// Frames for `ids`, in the order given (duplicates once).
pub fn get_chunks(st: Stores, ids: &[String]) -> Result<Vec<u8>> {
    let mut seen = HashSet::new();
    let mut want = Vec::new();
    for s in ids {
        let id = chunk::parse_id(s)?;
        if seen.insert(id) {
            want.push(id);
        }
    }
    let rows: Vec<ChunkRow> = st.db.read(|c| {
        let mut q = c.prepare_cached("SELECT id, stored_len, raw_len, small FROM chunks WHERE id = ?1").sql()?;
        want.iter()
            .map(|id| {
                use rusqlite::OptionalExtension;
                let (_, stored, raw, small) = q
                    .query_row([&id[..]], chunk_row)
                    .optional()
                    .sql()?
                    .ok_or_else(|| AmbarError::new(Code::NotFound, format!("Chunk {} is not on the server.", hex::encode(id))))?;
                Ok((*id, stored, raw, small))
            })
            .collect()
    })?;
    if rows.iter().map(|r| r.2).sum::<usize>() > chunk::MAX_BATCH || rows.iter().map(|r| r.1 + 36).sum::<usize>() > MAX_REPLY {
        return Err(AmbarError::invalid("Too much content in one request: ask for at most 64 MiB at a time."));
    }
    let small: Vec<&ChunkRow> = rows.iter().filter(|r| r.3).collect();
    let (small_bytes, big_bytes) = rayon::join(
        || st.small.read(|c| read_small(c, &small)),
        || rows.par_iter().filter(|r| !r.3).map(|r| read_object(st.data, &r.0, r.1)).collect::<Result<Vec<_>>>(),
    );
    let (mut small_bytes, mut big_bytes) = (small_bytes?.into_iter(), big_bytes?.into_iter());
    let mut out = Vec::with_capacity(rows.iter().map(|r| r.1 + 36).sum());
    for r in &rows {
        let bytes = if r.3 { small_bytes.next() } else { big_bytes.next() };
        chunk::write_frame(&mut out, &r.0, &bytes.expect("one per row"));
    }
    Ok(out)
}

pub fn damaged(id: &ChunkId) -> AmbarError {
    AmbarError::new(Code::Corrupt, format!("Chunk {} is missing or damaged on the server.", hex::encode(id)))
        .hint("The server's administrator should run `ambar verify` and restore from a backup.")
}

/// Reads small blobs (inside `Db::read`'s transaction), checking each length against its row.
pub fn read_small(c: &rusqlite::Connection, rows: &[&ChunkRow]) -> Result<Vec<Vec<u8>>> {
    use rusqlite::OptionalExtension;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut q = c.prepare_cached("SELECT data FROM blobs WHERE id = ?1").sql()?;
    let mut out = Vec::with_capacity(rows.len());
    for (id, stored_len, ..) in rows {
        match q.query_row([&id[..]], |r| r.get::<_, Vec<u8>>(0)).optional().sql()? {
            Some(b) if b.len() == *stored_len => out.push(b),
            _ => return Err(damaged(id)),
        }
    }
    Ok(out)
}

pub fn read_object(data: &Path, id: &ChunkId, stored_len: usize) -> Result<Vec<u8>> {
    let damaged = || damaged(id);
    match std::fs::read(object_path(data, id)) {
        Ok(b) if b.len() == stored_len => Ok(b),
        Ok(_) => Err(damaged()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(damaged()),
        Err(e) => Err(io_err(e)),
    }
}
