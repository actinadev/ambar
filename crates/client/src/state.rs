//! `.ambar/workspace.json` and `.ambar/state.db`.
//!
//! A `files` row says: this path is tracked at revision `rev` with content `file_id`; when the file
//! on disk had exactly `size` and `mtime_ns`, its content was `file_id` (`mtime_ns` -1: unknown,
//! the disk holds something else). `seen_ns` is when that was established; an mtime within 2 s of
//! it is not trusted (racily clean).

use ambar_core::model::*;
use ambar_core::paths;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

pub const RACY_NS: i64 = 2_000_000_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WsMeta {
    pub id: String,
    pub server_id: String,
    pub project_id: i64,
    pub project: String,
    #[serde(default)]
    pub created: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub path: String,
    pub rev: u64,
    pub file_id: String,
    pub size: u64,
    pub mtime_ns: i64,
    pub lockable: bool,
    pub seen_ns: i64,
}

impl Row {
    /// The disk file with this size and mtime is known to hold `file_id`.
    pub fn clean(&self, size: u64, mtime_ns: i64) -> bool {
        self.mtime_ns != -1 && self.size == size && self.mtime_ns == mtime_ns && self.seen_ns - self.mtime_ns > RACY_NS
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictRow {
    pub path: String,
    pub base_rev: u64,
    /// Empty: there was no base (an untracked file met a new upstream file).
    pub base_id: String,
    pub theirs_rev: u64,
    /// Empty: deleted upstream.
    pub theirs_id: String,
    /// Name in `.ambar/conflicts/` of my version, when the file on disk holds conflict markers.
    pub mine: String,
}

/// The last hash computed for a local file that differs from its row (or has none).
#[derive(Debug, Clone)]
pub struct HashRow {
    pub size: u64,
    pub mtime_ns: i64,
    pub seen_ns: i64,
    pub manifest: Manifest,
}

impl HashRow {
    pub fn valid(&self, size: u64, mtime_ns: i64) -> bool {
        self.size == size && self.mtime_ns == mtime_ns && self.seen_ns - self.mtime_ns > RACY_NS
    }
}

pub struct State {
    conn: Connection,
}

fn db_err(e: rusqlite::Error) -> AmbarError {
    match e.sqlite_error_code() {
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
            AmbarError::new(Code::WorkspaceBusy, "The workspace database is busy.")
                .hint("Wait for the other Ambar command to finish, then run this one again.")
        }
        Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase) => {
            AmbarError::new(Code::Corrupt, format!("The workspace database is damaged: {e}"))
                .hint("Move the project folder's .ambar aside, run `ambar clone <project> <new folder>` and copy your changed files over.")
        }
        Some(rusqlite::ErrorCode::DiskFull) => AmbarError::new(Code::DiskFull, "The disk is full."),
        _ => AmbarError::internal(format!("workspace database: {e}")),
    }
}

trait Db<T> {
    fn db(self) -> Result<T>;
}
impl<T> Db<T> for rusqlite::Result<T> {
    fn db(self) -> Result<T> {
        self.map_err(db_err)
    }
}

fn encode_chunks(chunks: &[ChunkRef]) -> Vec<u8> {
    let mut v = Vec::with_capacity(chunks.len() * 36);
    for c in chunks {
        let mut id = [0u8; 32];
        let _ = hex::decode_to_slice(&c.id, &mut id);
        v.extend_from_slice(&id);
        v.extend_from_slice(&c.len.to_le_bytes());
    }
    v
}

fn decode_chunks(b: &[u8]) -> Vec<ChunkRef> {
    b.as_chunks::<36>()
        .0
        .iter()
        .map(|c| ChunkRef { id: hex::encode(&c[..32]), len: u32::from_le_bytes(c[32..].try_into().unwrap()) })
        .collect()
}

fn row_of(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    Ok(Row {
        path: r.get(0)?,
        rev: r.get::<_, i64>(1)? as u64,
        file_id: r.get(2)?,
        size: r.get::<_, i64>(3)? as u64,
        mtime_ns: r.get(4)?,
        lockable: r.get(5)?,
        seen_ns: r.get(6)?,
    })
}

const ROW_COLS: &str = "path, rev, file_id, size, mtime_ns, lockable, seen_ns";

impl State {
    pub fn open(path: &Path) -> Result<State> {
        let conn = Connection::open(path).db()?;
        conn.busy_timeout(std::time::Duration::from_secs(20)).db()?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             CREATE TABLE IF NOT EXISTS files(path_key TEXT PRIMARY KEY, path TEXT NOT NULL, rev INTEGER NOT NULL,
                 file_id TEXT NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL, lockable INTEGER NOT NULL,
                 seen_ns INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE IF NOT EXISTS conflicts(path_key TEXT PRIMARY KEY, path TEXT NOT NULL, base_rev INTEGER NOT NULL,
                 base_id TEXT NOT NULL, theirs_rev INTEGER NOT NULL, theirs_id TEXT NOT NULL, mine TEXT NOT NULL DEFAULT '');
             CREATE TABLE IF NOT EXISTS hashes(path_key TEXT PRIMARY KEY, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL,
                 seen_ns INTEGER NOT NULL, file_id TEXT NOT NULL, chunks BLOB NOT NULL);
             CREATE TABLE IF NOT EXISTS held(path_key TEXT PRIMARY KEY, path TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )
        .db()?;
        Ok(State { conn })
    }

    /// Runs `f` in one transaction.
    pub fn tx<T>(&self, f: impl FnOnce(&State) -> Result<T>) -> Result<T> {
        let tx = self.conn.unchecked_transaction().db()?;
        let out = f(self)?;
        tx.commit().db()?;
        Ok(out)
    }

    pub fn rows(&self) -> Result<HashMap<String, Row>> {
        let mut st = self.conn.prepare_cached(&format!("SELECT {ROW_COLS}, path_key FROM files")).db()?;
        let it = st.query_map([], |r| Ok((r.get::<_, String>(7)?, row_of(r)?))).db()?;
        it.collect::<rusqlite::Result<_>>().db()
    }

    #[cfg(test)]
    pub fn row(&self, key: &str) -> Result<Option<Row>> {
        self.conn
            .prepare_cached(&format!("SELECT {ROW_COLS} FROM files WHERE path_key = ?1"))
            .db()?
            .query_row([key], row_of)
            .optional()
            .db()
    }

    pub fn count(&self) -> Result<u64> {
        self.conn.query_row("SELECT count(*) FROM files", [], |r| r.get::<_, i64>(0)).map(|n| n as u64).db()
    }

    pub fn max_rev(&self) -> Result<u64> {
        self.conn.query_row("SELECT coalesce(max(rev), 0) FROM files", [], |r| r.get::<_, i64>(0)).map(|n| n as u64).db()
    }

    pub fn put_row(&self, r: &Row) -> Result<()> {
        let key = paths::key(&r.path);
        self.conn
            .prepare_cached("INSERT OR REPLACE INTO files(path_key, path, rev, file_id, size, mtime_ns, lockable, seen_ns) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)")
            .db()?
            .execute(params![key, r.path, r.rev as i64, r.file_id, r.size as i64, r.mtime_ns, r.lockable, r.seen_ns])
            .db()?;
        Ok(())
    }

    pub fn del_row(&self, key: &str) -> Result<()> {
        self.conn.prepare_cached("DELETE FROM files WHERE path_key = ?1").db()?.execute([key]).db()?;
        Ok(())
    }

    /// Records that the disk file has this size and mtime and is still the row's content.
    /// The file was found unchanged by a read that began at `seen_ns`.
    pub fn touch(&self, key: &str, size: u64, mtime_ns: i64, seen_ns: i64) -> Result<()> {
        self.conn
            .prepare_cached("UPDATE files SET size = ?2, mtime_ns = ?3, seen_ns = ?4 WHERE path_key = ?1")
            .db()?
            .execute(params![key, size as i64, mtime_ns, seen_ns])
            .db()?;
        Ok(())
    }

    pub fn conflicts(&self) -> Result<HashMap<String, ConflictRow>> {
        let mut st =
            self.conn.prepare_cached("SELECT path_key, path, base_rev, base_id, theirs_rev, theirs_id, mine FROM conflicts").db()?;
        let it = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    ConflictRow {
                        path: r.get(1)?,
                        base_rev: r.get::<_, i64>(2)? as u64,
                        base_id: r.get(3)?,
                        theirs_rev: r.get::<_, i64>(4)? as u64,
                        theirs_id: r.get(5)?,
                        mine: r.get(6)?,
                    },
                ))
            })
            .db()?;
        it.collect::<rusqlite::Result<_>>().db()
    }

    pub fn put_conflict(&self, c: &ConflictRow) -> Result<()> {
        self.conn
            .prepare_cached("INSERT OR REPLACE INTO conflicts(path_key, path, base_rev, base_id, theirs_rev, theirs_id, mine) VALUES (?1,?2,?3,?4,?5,?6,?7)")
            .db()?
            .execute(params![paths::key(&c.path), c.path, c.base_rev as i64, c.base_id, c.theirs_rev as i64, c.theirs_id, c.mine])
            .db()?;
        Ok(())
    }

    pub fn del_conflict(&self, key: &str) -> Result<()> {
        self.conn.prepare_cached("DELETE FROM conflicts WHERE path_key = ?1").db()?.execute([key]).db()?;
        Ok(())
    }

    #[cfg(test)]
    pub fn hash(&self, key: &str) -> Result<Option<HashRow>> {
        self.conn
            .prepare_cached("SELECT size, mtime_ns, seen_ns, file_id, chunks FROM hashes WHERE path_key = ?1")
            .db()?
            .query_row([key], |r| {
                let chunks = decode_chunks(&r.get::<_, Vec<u8>>(4)?);
                let size = r.get::<_, i64>(0)? as u64;
                Ok(HashRow { size, mtime_ns: r.get(1)?, seen_ns: r.get(2)?, manifest: Manifest { file_id: r.get(3)?, size, chunks } })
            })
            .optional()
            .db()
    }

    pub fn hashes(&self) -> Result<HashMap<String, HashRow>> {
        let mut st = self.conn.prepare_cached("SELECT path_key, size, mtime_ns, seen_ns, file_id, chunks FROM hashes").db()?;
        let it = st
            .query_map([], |r| {
                let size = r.get::<_, i64>(1)? as u64;
                Ok((
                    r.get::<_, String>(0)?,
                    HashRow {
                        size,
                        mtime_ns: r.get(2)?,
                        seen_ns: r.get(3)?,
                        manifest: Manifest { file_id: r.get(4)?, size, chunks: decode_chunks(&r.get::<_, Vec<u8>>(5)?) },
                    },
                ))
            })
            .db()?;
        it.collect::<rusqlite::Result<_>>().db()
    }

    pub fn put_hash(&self, key: &str, h: &HashRow) -> Result<()> {
        self.conn
            .prepare_cached("INSERT OR REPLACE INTO hashes(path_key, size, mtime_ns, seen_ns, file_id, chunks) VALUES (?1,?2,?3,?4,?5,?6)")
            .db()?
            .execute(params![key, h.size as i64, h.mtime_ns, h.seen_ns, h.manifest.file_id, encode_chunks(&h.manifest.chunks)])
            .db()?;
        Ok(())
    }

    pub fn del_hash(&self, key: &str) -> Result<()> {
        self.conn.prepare_cached("DELETE FROM hashes WHERE path_key = ?1").db()?.execute([key]).db()?;
        Ok(())
    }

    /// Locks this workspace holds, as last known: key → path.
    pub fn held(&self) -> Result<HashMap<String, String>> {
        let mut st = self.conn.prepare_cached("SELECT path_key, path FROM held").db()?;
        let it = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).db()?;
        it.collect::<rusqlite::Result<_>>().db()
    }

    pub fn set_held(&self, path: &str, held: bool) -> Result<()> {
        let key = paths::key(path);
        if held {
            self.conn.prepare_cached("INSERT OR REPLACE INTO held(path_key, path) VALUES (?1, ?2)").db()?.execute([&key, path]).db()?;
        } else {
            self.conn.prepare_cached("DELETE FROM held WHERE path_key = ?1").db()?.execute([&key]).db()?;
        }
        Ok(())
    }

    pub fn replace_held(&self, paths: &[String]) -> Result<()> {
        self.tx(|s| {
            s.conn.execute("DELETE FROM held", []).db()?;
            for p in paths {
                s.set_held(p, true)?;
            }
            Ok(())
        })
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        self.conn.prepare_cached("SELECT value FROM meta WHERE key = ?1").db()?.query_row([key], |r| r.get(0)).optional().db()
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.conn.prepare_cached("INSERT OR REPLACE INTO meta(key, value) VALUES (?1, ?2)").db()?.execute([key, value]).db()?;
        Ok(())
    }

    pub fn del_meta(&self, key: &str) -> Result<()> {
        self.conn.prepare_cached("DELETE FROM meta WHERE key = ?1").db()?.execute([key]).db()?;
        Ok(())
    }

    pub fn synced_to(&self) -> Result<u64> {
        Ok(self.meta("synced_to")?.and_then(|v| v.parse().ok()).unwrap_or(0))
    }

    pub fn set_synced_to(&self, n: u64) -> Result<()> {
        self.set_meta("synced_to", &n.to_string())
    }

    pub fn project(&self) -> Result<Option<ProjectInfo>> {
        Ok(self.meta("project")?.and_then(|v| serde_json::from_str(&v).ok()))
    }

    pub fn set_project(&self, p: &ProjectInfo) -> Result<()> {
        self.set_meta("project", &serde_json::to_string(p).map_err(AmbarError::internal)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_hashes_and_meta_round_trip() {
        let d = tempfile::tempdir().unwrap();
        let s = State::open(&d.path().join("state.db")).unwrap();
        let r = Row { path: "Ağaç/Ev.uasset".into(), rev: 3, file_id: "ab".into(), size: 10, mtime_ns: 5, lockable: true, seen_ns: 9 };
        s.tx(|s| s.put_row(&r)).unwrap();
        assert_eq!(s.row(&paths::key("ağaç/ev.UASSET")).unwrap().unwrap(), r);
        assert_eq!(s.max_rev().unwrap(), 3);
        let m = Manifest { file_id: "f".into(), size: 7, chunks: vec![ChunkRef { id: "11".repeat(32), len: 7 }] };
        s.put_hash("k", &HashRow { size: 7, mtime_ns: 1, seen_ns: 2, manifest: m.clone() }).unwrap();
        assert_eq!(s.hash("k").unwrap().unwrap().manifest, m);
        s.set_synced_to(42).unwrap();
        assert_eq!(s.synced_to().unwrap(), 42);
        s.set_held("A.png", true).unwrap();
        assert_eq!(s.held().unwrap().get("a.png").map(String::as_str), Some("A.png"));
        // A failed transaction leaves nothing behind.
        let _ = s.tx(|s| {
            s.del_row(&paths::key(&r.path))?;
            Err::<(), _>(AmbarError::invalid("x"))
        });
        assert!(s.row(&paths::key(&r.path)).unwrap().is_some());
    }

    #[test]
    fn racily_clean_rows_are_not_trusted() {
        let mut r = Row { path: "a".into(), rev: 1, file_id: "x".into(), size: 1, mtime_ns: 1_000, lockable: false, seen_ns: 1_500 };
        assert!(!r.clean(1, 1_000));
        r.seen_ns = 1_000 + 3 * RACY_NS;
        assert!(r.clean(1, 1_000) && !r.clean(2, 1_000) && !r.clean(1, 999));
        r.mtime_ns = -1;
        assert!(!r.clean(1, -1));
    }
}
