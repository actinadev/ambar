//! The SQLite database: schema, connections and every query.
//!
//! One writer connection behind a mutex (every write is a `BEGIN IMMEDIATE` transaction on it, so
//! writes are serial and change numbers have no gaps) and a small pool of readers, which WAL lets
//! run beside the writer. Callers run all of this on blocking threads.

use crate::store::disk_full;
use ambar_core::model::*;
use ambar_core::{AmbarError, Code, Result, chunk, paths, rules};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

pub trait SqlResult<T> {
    fn sql(self) -> Result<T>;
}
impl<T> SqlResult<T> for rusqlite::Result<T> {
    fn sql(self) -> Result<T> {
        self.map_err(sql_err)
    }
}
pub fn sql_err(e: rusqlite::Error) -> AmbarError {
    if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull) {
        return disk_full();
    }
    AmbarError::internal(format!("database error: {e}"))
}

const SCHEMA_V1: &str = r#"
CREATE TABLE users (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    name_key TEXT NOT NULL UNIQUE,
    role TEXT NOT NULL,
    created INTEGER NOT NULL,
    last_seen INTEGER,
    disabled INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE tokens (
    hash BLOB PRIMARY KEY,
    user_id INTEGER NOT NULL,
    device TEXT NOT NULL,
    created INTEGER NOT NULL
) WITHOUT ROWID;
CREATE INDEX tokens_user ON tokens (user_id);
CREATE TABLE invites (
    hash BLOB PRIMARY KEY,
    name TEXT NOT NULL,
    role TEXT NOT NULL,
    created INTEGER NOT NULL,
    expires INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE projects (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    name_key TEXT NOT NULL UNIQUE,
    engine TEXT NOT NULL,
    lock_patterns TEXT NOT NULL,
    head INTEGER NOT NULL DEFAULT 0,
    lock_version INTEGER NOT NULL DEFAULT 0,
    files INTEGER NOT NULL DEFAULT 0,
    size INTEGER NOT NULL DEFAULT 0,
    created INTEGER NOT NULL
);
CREATE TABLE changes (
    project INTEGER NOT NULL,
    change INTEGER NOT NULL,
    user_id INTEGER NOT NULL,
    agent TEXT,
    message TEXT NOT NULL,
    time INTEGER NOT NULL,
    files INTEGER NOT NULL,
    PRIMARY KEY (project, change)
) WITHOUT ROWID;
-- op: 0 add, 1 edit, 2 delete. file_id is '' for deletes.
CREATE TABLE revisions (
    project INTEGER NOT NULL,
    change INTEGER NOT NULL,
    path_key TEXT NOT NULL,
    path TEXT NOT NULL,
    op INTEGER NOT NULL,
    file_id TEXT NOT NULL,
    size INTEGER NOT NULL,
    prev_rev INTEGER NOT NULL,
    prev_file_id TEXT NOT NULL,
    moved_from TEXT,
    PRIMARY KEY (project, change, path_key)
) WITHOUT ROWID;
CREATE INDEX revisions_path ON revisions (project, path_key, change);
CREATE INDEX revisions_file ON revisions (file_id);
-- The latest revision of every path, deletions included: the index behind sync deltas.
CREATE TABLE heads (
    project INTEGER NOT NULL,
    path_key TEXT NOT NULL,
    path TEXT NOT NULL,
    rev INTEGER NOT NULL,
    deleted INTEGER NOT NULL,
    file_id TEXT NOT NULL,
    size INTEGER NOT NULL,
    PRIMARY KEY (project, path_key)
) WITHOUT ROWID;
CREATE INDEX heads_rev ON heads (project, rev);
-- chunks: 36 bytes per chunk, id[32] || raw length u32 LE.
CREATE TABLE manifests (
    file_id TEXT PRIMARY KEY,
    size INTEGER NOT NULL,
    chunks BLOB NOT NULL
) WITHOUT ROWID;
-- A row exists only once the chunk's bytes are durable: rows are what "trusted" means.
-- small: 1 when the bytes are in small.db, 0 when they are a file in objects/. Recorded rather than
-- derived from stored_len, so changing the size threshold never loses track of existing chunks.
CREATE TABLE chunks (
    id BLOB PRIMARY KEY,
    stored_len INTEGER NOT NULL,
    raw_len INTEGER NOT NULL,
    created INTEGER NOT NULL,
    small INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE locks (
    project INTEGER NOT NULL,
    path_key TEXT NOT NULL,
    path TEXT NOT NULL,
    user_id INTEGER NOT NULL,
    workspace TEXT NOT NULL,
    device TEXT NOT NULL,
    agent TEXT,
    since INTEGER NOT NULL,
    PRIMARY KEY (project, path_key)
) WITHOUT ROWID;
CREATE INDEX locks_user ON locks (user_id);
CREATE TABLE nonces (
    project INTEGER NOT NULL,
    user_id INTEGER NOT NULL,
    nonce TEXT NOT NULL,
    change INTEGER NOT NULL,
    PRIMARY KEY (project, user_id, nonce)
) WITHOUT ROWID;
CREATE TABLE shelves (
    id INTEGER PRIMARY KEY,
    project INTEGER NOT NULL,
    user_id INTEGER NOT NULL,
    agent TEXT,
    message TEXT NOT NULL,
    time INTEGER NOT NULL,
    files INTEGER NOT NULL
);
CREATE INDEX shelves_project ON shelves (project);
CREATE TABLE shelf_files (
    shelf INTEGER NOT NULL,
    path TEXT NOT NULL,
    op INTEGER NOT NULL,
    base_rev INTEGER NOT NULL,
    file_id TEXT,
    moved_from TEXT,
    PRIMARY KEY (shelf, path)
) WITHOUT ROWID;
CREATE INDEX shelf_files_file ON shelf_files (file_id);
"#;

/// Accounts (DESIGN §12): passwords, and tokens that are sessions with a public id and an end. Sessions
/// from before get 30 days from now. The invite's `reset` lets it replace an account's password.
const SCHEMA_V2: &str = r#"
ALTER TABLE users ADD COLUMN password TEXT;
ALTER TABLE tokens ADD COLUMN id TEXT NOT NULL DEFAULT '';
ALTER TABLE tokens ADD COLUMN last_seen INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tokens ADD COLUMN expires INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tokens ADD COLUMN remember INTEGER NOT NULL DEFAULT 1;
UPDATE tokens SET id = lower(hex(randomblob(8))), last_seen = created,
    expires = CAST(strftime('%s', 'now') AS INTEGER) + 2592000;
CREATE UNIQUE INDEX tokens_id ON tokens (id);
ALTER TABLE invites ADD COLUMN reset INTEGER NOT NULL DEFAULT 0;
"#;

/// `small.db`: the bytes of chunks whose stored form is at most `store::SMALL_MAX`. A rowid table
/// keeps big values out of the id index, so lookups stay shallow and inserts append.
const SMALL_SCHEMA_V1: &str = "CREATE TABLE blobs (id BLOB PRIMARY KEY, data BLOB NOT NULL);";

/// Migration steps of each database; entry `v` brings version `v` to `v + 1`.
const MAIN_STEPS: &[&str] = &[SCHEMA_V1, SCHEMA_V2];
const SMALL_STEPS: &[&str] = &[SMALL_SCHEMA_V1];

/// Caps what a WAL file keeps on disk after a checkpoint.
const JOURNAL_SIZE_LIMIT: &str = "PRAGMA journal_size_limit = 67108864;";

pub fn connect(path: &Path) -> Result<Connection> {
    let c = Connection::open(path).sql()?;
    c.busy_timeout(Duration::from_secs(60)).sql()?;
    c.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(())).sql()?;
    c.execute_batch("PRAGMA synchronous = FULL;").sql()?;
    c.execute_batch(JOURNAL_SIZE_LIMIT).sql()?;
    Ok(c)
}

pub fn connect_small(path: &Path) -> Result<Connection> {
    let c = Connection::open(path).sql()?;
    c.busy_timeout(Duration::from_secs(60)).sql()?;
    // Only a new, empty database takes these; they are fixed once it has a table.
    c.execute_batch("PRAGMA page_size = 16384; PRAGMA auto_vacuum = INCREMENTAL;").sql()?;
    c.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(())).sql()?;
    c.execute_batch("PRAGMA synchronous = FULL;").sql()?;
    c.execute_batch(JOURNAL_SIZE_LIMIT).sql()?;
    Ok(c)
}

/// Opens `small.db` for maintenance, creating its schema if needed (only where no server runs).
pub fn open_small_for_write(path: &Path) -> Result<Connection> {
    let mut c = connect_small(path)?;
    migrate(&mut c, SMALL_STEPS, None)?;
    Ok(c)
}

fn version(c: &Connection) -> Result<i64> {
    c.query_row("PRAGMA user_version", [], |r| r.get(0)).sql()
}

fn too_new() -> AmbarError {
    AmbarError::new(Code::IncompatibleVersion, "This data directory was written by a newer version of Ambar.")
        .hint("Update Ambar on this computer.")
}

/// Before an upgrade of `ambar.db`: a complete, flushed copy in `ambar.db.before-v<latest>`, the way
/// back to the version of Ambar that wrote it. A failure ends the upgrade before it starts. No file is
/// ever replaced: a good copy of the same state (from an upgrade that was interrupted) is used as it
/// is, and otherwise the new copy gets a name nothing has yet.
fn copy_before_upgrade(c: &Connection, path: &Path, latest: i64) -> Result<()> {
    // Enough to tell two states of one server apart.
    const STATE: &str = "SELECT (SELECT count(*) || ' ' || total(head) || ' ' || total(lock_version) FROM projects) || ' ' || \
        ifnull((SELECT group_concat(name || engine || lock_patterns, '/' ORDER BY id) FROM projects), '') || ' ' || \
        ifnull((SELECT group_concat(name || role || disabled || ifnull(last_seen, ''), '/' ORDER BY id) FROM users), '') || ' ' || \
        (SELECT count(*) || ' ' || total(created) FROM tokens) || ' ' || (SELECT count(*) || ' ' || total(created) FROM invites) || ' ' || \
        (SELECT count(*) || ' ' || total(since) FROM locks) || ' ' || (SELECT count(*) || ' ' || total(id) FROM shelves) || ' ' || \
        (SELECT count(*) FROM chunks)";
    let state = |c: &Connection| -> Result<(i64, String)> { Ok((version(c)?, c.query_row(STATE, [], |r| r.get(0)).sql()?)) };
    let good = |p: &Path| -> Result<(i64, String)> {
        let c = Connection::open_with_flags(p, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).sql()?;
        c.busy_timeout(Duration::from_secs(10)).sql()?;
        let check: String = c.query_row("PRAGMA quick_check", [], |r| r.get(0)).sql()?;
        if check != "ok" {
            return Err(AmbarError::new(Code::Corrupt, "the copy is damaged"));
        }
        state(&c)
    };
    let failed = |e: AmbarError| {
        AmbarError::new(e.code, format!("The database could not be copied before its upgrade, so nothing was changed: {}", e.message))
            .hint("Make sure the disk of the server's data folder has free space, then start Ambar again.")
    };
    let mine = state(c)?;
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = format!("{}.before-v{latest}", path.file_name().unwrap_or_default().to_string_lossy());
    let copies = std::fs::read_dir(dir).map_err(|e| failed(crate::store::io_err(e)))?.flatten();
    if copies.filter(|e| e.file_name().to_string_lossy().starts_with(&name)).any(|e| good(&e.path()).is_ok_and(|theirs| theirs == mine)) {
        return Ok(());
    }
    // `tmp` is emptied whenever the server starts.
    let tmp_dir = Some(dir.join("tmp")).filter(|t| t.exists()).unwrap_or_else(|| dir.to_path_buf());
    let r = (|| {
        let tmp = tempfile::Builder::new().prefix(".upgrade-").tempfile_in(tmp_dir).map_err(crate::store::io_err)?.into_temp_path();
        let target = tmp.to_str().ok_or_else(|| AmbarError::invalid("the path of the data folder is not valid Unicode"))?;
        c.execute("VACUUM INTO ?1", [target]).sql()?;
        // Windows flushes only through a handle with write access.
        std::fs::OpenOptions::new().write(true).open(&tmp).and_then(|f| f.sync_all()).map_err(crate::store::io_err)?;
        if good(&tmp)? != mine {
            return Err(AmbarError::internal("the copy differs from the database"));
        }
        let names = std::iter::once(name.clone()).chain((0..).map(|i| match i {
            0 => format!("{name}-{}", crate::now()),
            _ => format!("{name}-{}-{i}", crate::now()),
        }));
        place_new(tmp, names.map(|n| dir.join(n)))?;
        crate::store::sync_dir(dir)
    })();
    r.map_err(failed)
}

/// Moves a file to the first of `names` that does not exist.
fn place_new(mut tmp: tempfile::TempPath, names: impl Iterator<Item = PathBuf>) -> Result<()> {
    // A virus scanner may hold a new file for a moment.
    let mut tries = 0;
    for to in names {
        loop {
            match tmp.persist_noclobber(&to) {
                Ok(()) => return Ok(()),
                Err(e) if to.exists() => {
                    tmp = e.path;
                    break;
                }
                Err(e) if tries < 20 && e.error.kind() == std::io::ErrorKind::PermissionDenied => {
                    tmp = e.path;
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(10 * tries));
                }
                Err(e) => return Err(crate::store::io_err(e.error)),
            }
        }
    }
    Err(AmbarError::internal("no free name for the copy"))
}

/// Changes whenever another connection has committed to the database.
fn data_version(c: &Connection) -> Result<i64> {
    c.query_row("PRAGMA data_version", [], |r| r.get(0)).sql()
}

/// Upgrades `ambar.db`, whose copy must hold everything the upgrade starts from.
fn upgrade(c: &mut Connection, path: &Path, steps: &[&str]) -> Result<()> {
    let latest = steps.len() as i64;
    for _ in 0..5 {
        let copied = if (1..latest).contains(&version(c)?) {
            let seen = data_version(c)?;
            copy_before_upgrade(c, path, latest)?;
            Some(seen)
        } else {
            None
        };
        if migrate(c, steps, copied)? {
            return Ok(());
        }
    }
    Err(AmbarError::new(Code::AlreadyExists, "The database keeps changing, so it was not upgraded: another Ambar is using it.")
        .hint("Quit the other Ambar, then start again."))
}

/// Brings a database to the version `steps.len()`. Each step runs in the same transaction as the
/// version bump. False, with nothing changed: data was found that is not in the copy made when
/// [`data_version`] was `copied`.
fn migrate(c: &mut Connection, steps: &[&str], copied: Option<i64>) -> Result<bool> {
    let latest = steps.len() as i64;
    let tx = c.transaction_with_behavior(TransactionBehavior::Exclusive).sql()?;
    let mut v: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0)).sql()?;
    if v > latest {
        return Err(too_new());
    }
    // Nobody else can write from here on.
    if (1..latest).contains(&v) && copied != Some(data_version(&tx)?) {
        return Ok(false);
    }
    while v < latest {
        // A later step may also need Rust code (e.g. to rewrite values); add it here by version.
        tx.execute_batch(steps[v as usize]).sql()?;
        v += 1;
    }
    tx.execute_batch(&format!("PRAGMA user_version = {v}")).sql()?;
    tx.commit().sql()?;
    Ok(true)
}

pub struct Db {
    path: PathBuf,
    small: bool,
    writer: Mutex<Connection>,
    readers: Mutex<Vec<Connection>>,
}

const IDLE_READERS: usize = 8;

/// `ambar.db` beside a server that may be running: never upgrades it.
pub fn connect_current(path: &Path) -> Result<Connection> {
    let c = connect(path)?;
    match version(&c)?.cmp(&(MAIN_STEPS.len() as i64)) {
        std::cmp::Ordering::Equal => Ok(c),
        std::cmp::Ordering::Greater => Err(too_new()),
        std::cmp::Ordering::Less => {
            Err(AmbarError::new(Code::IncompatibleVersion, "This server's data was last used by an older version of Ambar.")
                .hint("Stop the running server and start it with this version (`ambar host`), then try again."))
        }
    }
}

impl Db {
    /// `ambar.db`.
    pub fn open(path: &Path) -> Result<Db> {
        let mut writer = connect(path)?;
        // A first import touches tens of MiB of index pages in one transaction.
        writer.execute_batch("PRAGMA cache_size = -65536;").sql()?;
        upgrade(&mut writer, path, MAIN_STEPS)?;
        Ok(Db { path: path.to_path_buf(), small: false, writer: Mutex::new(writer), readers: Mutex::new(Vec::new()) })
    }

    /// `small.db`.
    pub fn open_small(path: &Path) -> Result<Db> {
        let writer = open_small_for_write(path)?;
        Ok(Db { path: path.to_path_buf(), small: true, writer: Mutex::new(writer), readers: Mutex::new(Vec::new()) })
    }

    /// Runs `f` in one read transaction: every query in it sees the same snapshot, even while
    /// writes commit beside it.
    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let pooled = self.readers.lock().unwrap_or_else(|e| e.into_inner()).pop();
        let c = match pooled {
            Some(c) => c,
            None if self.small => connect_small(&self.path)?,
            None => connect(&self.path)?,
        };
        let r = c.unchecked_transaction().sql().and_then(|tx| f(&tx));
        let mut pool = self.readers.lock().unwrap_or_else(|e| e.into_inner());
        if pool.len() < IDLE_READERS {
            pool.push(c);
        }
        r
    }

    /// Runs `f` in one `BEGIN IMMEDIATE` transaction, committed only if it returns `Ok`.
    pub fn write<T>(&self, f: impl FnOnce(&Transaction) -> Result<T>) -> Result<T> {
        let mut c = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate).sql()?;
        let r = f(&tx)?;
        tx.commit().sql()?;
        checkpoint(&c, &self.path);
        Ok(r)
    }
}

/// SQLite checkpoints on its own once a commit leaves 1000 pages in the WAL, but a checkpoint cannot
/// pass a page a reader still uses, and the WAL only starts over once one has completed. Should
/// readers keep that from happening, the WAL file keeps growing: past 256 MiB, wait for the readers
/// (bounded by the busy timeout) and reset it. One `stat` per commit otherwise.
fn checkpoint(c: &Connection, path: &Path) {
    const MAX_WAL: u64 = 256 << 20;
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    if std::fs::metadata(&wal).is_ok_and(|m| m.len() > MAX_WAL)
        && let Err(e) = c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
    {
        tracing::warn!("WAL checkpoint failed: {e}");
    }
}

// ───────────────────────────── conversions ─────────────────────────────

pub fn role_str(r: Role) -> &'static str {
    match r {
        Role::Viewer => "viewer",
        Role::Member => "member",
        Role::Admin => "admin",
    }
}
fn parse_role(s: &str) -> Role {
    match s {
        "admin" => Role::Admin,
        "member" => Role::Member,
        _ => Role::Viewer,
    }
}
fn engine_str(e: Engine) -> String {
    serde_json::to_value(e).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_else(|| "other".into())
}
fn parse_engine(s: &str) -> Engine {
    serde_json::from_value(serde_json::Value::String(s.into())).unwrap_or_default()
}
fn op_code(op: FileOp) -> i64 {
    match op {
        FileOp::Add => 0,
        FileOp::Edit => 1,
        FileOp::Delete => 2,
    }
}
fn parse_op(v: i64) -> FileOp {
    match v {
        0 => FileOp::Add,
        1 => FileOp::Edit,
        _ => FileOp::Delete,
    }
}
fn u(v: i64) -> u64 {
    v.max(0) as u64
}
fn i(v: u64) -> i64 {
    v.min(i64::MAX as u64) as i64
}

pub fn encode_chunks(m: &Manifest) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(m.chunks.len() * 36);
    for c in &m.chunks {
        out.extend_from_slice(&chunk::parse_id(&c.id)?);
        out.extend_from_slice(&c.len.to_le_bytes());
    }
    Ok(out)
}

pub fn decode_chunks(blob: &[u8]) -> Result<Vec<(chunk::ChunkId, u32)>> {
    if !blob.len().is_multiple_of(36) {
        return Err(AmbarError::new(Code::Corrupt, "A file manifest in the database is damaged."));
    }
    Ok(blob.as_chunks::<36>().0.iter().map(|c| (c[..32].try_into().unwrap(), u32::from_le_bytes(c[32..].try_into().unwrap()))).collect())
}

fn manifest_from_row(file_id: String, size: i64, blob: &[u8]) -> Result<Manifest> {
    let chunks = decode_chunks(blob)?.into_iter().map(|(id, len)| ChunkRef { id: hex::encode(id), len }).collect();
    Ok(Manifest { file_id, size: u(size), chunks })
}

/// Names of users and projects: trimmed, letters, digits, `-_.` and spaces.
pub fn check_name(what: &str, name: &str, max: usize) -> Result<String> {
    let n = name.trim();
    let len = n.chars().count();
    if len == 0 || len > max {
        return Err(AmbarError::invalid(format!("A {what} name must be 1 to {max} characters long.")));
    }
    if !n.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ')) {
        return Err(AmbarError::invalid(format!("A {what} name may only contain letters, digits, spaces and - _ .")));
    }
    Ok(n.to_string())
}
fn name_key(n: &str) -> String {
    paths::key(n)
}

/// Free-form labels from clients (device, agent, workspace): bounded, without control characters.
pub fn label(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(max).collect::<String>().trim().to_string()
}

pub fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    rand::fill(&mut b[..]);
    hex::encode(b)
}

pub fn secret_hash(secret: &str) -> [u8; 32] {
    *blake3::hash(secret.trim().as_bytes()).as_bytes()
}

// ───────────────────────────── users ─────────────────────────────

/// "Keep me signed in": this long, counted again from every use.
pub const REMEMBERED_SECS: i64 = 30 * 86_400;
/// Otherwise: this long after signing in, however much it is used.
pub const SHORT_SECS: i64 = 12 * 3600;
/// A session's `last_seen` and `expires` are written at most this often.
pub const TOUCH_SECS: i64 = 3600;

/// The account behind a session.
#[derive(Debug, Clone)]
pub struct AuthUser {
    pub id: i64,
    pub name: String,
    pub role: Role,
    pub disabled: bool,
    pub last_seen: Option<i64>,
    pub session: AuthSession,
}

#[derive(Debug, Clone)]
pub struct AuthSession {
    pub last_seen: i64,
    pub expires: i64,
}

/// The session with this token hash, expired ones included: callers go through [`auth`] unless they
/// want to clean up.
pub fn session(c: &Connection, hash: &[u8; 32]) -> Result<Option<AuthUser>> {
    c.prepare_cached(
        "SELECT u.id, u.name, u.role, u.disabled, u.last_seen, t.last_seen, t.expires FROM tokens t \
         JOIN users u ON u.id = t.user_id WHERE t.hash = ?1",
    )
    .sql()?
    .query_row([&hash[..]], |r| {
        Ok(AuthUser {
            id: r.get(0)?,
            name: r.get(1)?,
            role: parse_role(&r.get::<_, String>(2)?),
            disabled: r.get(3)?,
            last_seen: r.get(4)?,
            session: AuthSession { last_seen: r.get(5)?, expires: r.get(6)? },
        })
    })
    .optional()
    .sql()
}

/// The user of a session that has not expired.
pub fn auth(c: &Connection, hash: &[u8; 32], now: i64) -> Result<Option<AuthUser>> {
    Ok(session(c, hash)?.filter(|u| u.session.expires > now))
}

pub fn touch_user(tx: &Transaction, user: i64, now: i64) -> Result<()> {
    tx.execute("UPDATE users SET last_seen = ?2 WHERE id = ?1", params![user, now]).sql()?;
    Ok(())
}

/// Records the use of a session, which extends it if it is a remembered one. Never brings an ended or
/// expired session back.
pub fn touch_session(tx: &Transaction, hash: &[u8; 32], now: i64) -> Result<()> {
    tx.execute(
        "UPDATE tokens SET last_seen = ?2, expires = CASE WHEN remember THEN ?2 + ?3 ELSE expires END \
         WHERE hash = ?1 AND expires > ?2 AND last_seen <= ?2 - ?4",
        params![&hash[..], now, REMEMBERED_SECS, TOUCH_SECS],
    )
    .sql()?;
    Ok(())
}

pub fn drop_expired_sessions(tx: &Transaction, now: i64) -> Result<()> {
    tx.execute("DELETE FROM tokens WHERE expires <= ?1", [now]).sql()?;
    Ok(())
}

/// Starts a session and returns its token.
pub fn create_session(tx: &Transaction, user: i64, device: &str, remember: bool, now: i64) -> Result<String> {
    drop_expired_sessions(tx, now)?;
    let token = random_hex(32);
    let device = label(device, 64);
    tx.execute(
        "INSERT INTO tokens (hash, user_id, device, created, id, last_seen, expires, remember) VALUES (?1, ?2, ?3, ?4, ?5, ?4, ?6, ?7)",
        params![
            &secret_hash(&token)[..],
            user,
            if device.is_empty() { "unknown".into() } else { device },
            now,
            random_hex(8),
            now + if remember { REMEMBERED_SECS } else { SHORT_SECS },
            remember,
        ],
    )
    .sql()?;
    touch_user(tx, user, now)?;
    Ok(token)
}

/// Open sessions of one user or of everybody, the most recently used first.
pub fn sessions(c: &Connection, user: Option<i64>, current: &[u8; 32], now: i64) -> Result<Vec<SessionInfo>> {
    let mut st = c
        .prepare(
            "SELECT t.id, u.name, t.device, t.created, t.last_seen, t.expires, t.hash = ?1 FROM tokens t JOIN users u ON u.id = t.user_id \
             WHERE t.expires > ?2 AND (?3 IS NULL OR t.user_id = ?3) ORDER BY t.last_seen DESC, t.created DESC, t.id",
        )
        .sql()?;
    st.query_map(params![&current[..], now, user], |r| {
        Ok(SessionInfo {
            id: r.get(0)?,
            user: r.get(1)?,
            device: r.get(2)?,
            created: r.get(3)?,
            last_seen: r.get(4)?,
            expires: r.get(5)?,
            current: r.get(6)?,
        })
    })
    .sql()?
    .collect::<rusqlite::Result<_>>()
    .sql()
}

/// Ends a session by its public id, or the caller's own as `current`. Other people's only for admins;
/// to everybody else they do not exist.
pub fn end_session(tx: &Transaction, by: &AuthUser, current: &[u8; 32], id: &str) -> Result<()> {
    let n = if id == "current" {
        tx.execute("DELETE FROM tokens WHERE hash = ?1", [&current[..]])
    } else {
        tx.execute("DELETE FROM tokens WHERE id = ?1 AND (?2 OR user_id = ?3)", params![id, by.role == Role::Admin, by.id])
    }
    .sql()?;
    if n == 0 {
        return Err(AmbarError::new(Code::NotFound, "There is no such session; it may have ended already.")
            .hint("`ambar devices` lists the computers that are signed in."));
    }
    Ok(())
}

const USER_COLS: &str = "name, role, created, last_seen, disabled, password IS NOT NULL";

fn user_info(r: &rusqlite::Row) -> rusqlite::Result<UserInfo> {
    Ok(UserInfo {
        name: r.get(0)?,
        role: parse_role(&r.get::<_, String>(1)?),
        created: r.get(2)?,
        last_seen: r.get(3)?,
        disabled: r.get(4)?,
        password_set: r.get(5)?,
    })
}

pub fn users(c: &Connection) -> Result<Vec<UserInfo>> {
    let mut st = c.prepare(&format!("SELECT {USER_COLS} FROM users ORDER BY name_key")).sql()?;
    st.query_map([], user_info).sql()?.collect::<rusqlite::Result<_>>().sql()
}

pub fn user_by_id(c: &Connection, id: i64) -> Result<UserInfo> {
    c.query_row(&format!("SELECT {USER_COLS} FROM users WHERE id = ?1"), [id], user_info).sql()
}

/// What decides whether somebody may sign in to an account.
#[derive(Debug, Clone)]
pub struct Account {
    pub id: i64,
    pub name: String,
    pub role: Role,
    pub disabled: bool,
    /// Argon2id PHC string.
    pub password: Option<String>,
}

pub fn account(c: &Connection, name: &str) -> Result<Option<Account>> {
    c.query_row("SELECT id, name, role, disabled, password FROM users WHERE name_key = ?1", [name_key(name.trim())], |r| {
        Ok(Account { id: r.get(0)?, name: r.get(1)?, role: parse_role(&r.get::<_, String>(2)?), disabled: r.get(3)?, password: r.get(4)? })
    })
    .optional()
    .sql()
}

fn existing(c: &Connection, name: &str) -> Result<Account> {
    account(c, name)?.ok_or_else(|| {
        AmbarError::new(Code::NotFound, format!("There is no user {:?}.", name.trim())).hint("`ambar users` lists everybody.")
    })
}

/// One answer for an unknown name, a wrong password, a revoked account and one without a password.
pub fn bad_login() -> AmbarError {
    AmbarError::new(Code::BadLogin, "Wrong user name or password.")
        .hint("Forgotten? An admin of the server makes a reset link with `ambar invite <name> --reset`; on the computer that runs the server, `ambar password reset <name>` works too.")
}

/// Signs in after `verified`, the stored hash, matched the password. It must still be the stored one:
/// checking takes a while, and the password may have been changed or the account revoked meanwhile.
pub fn login(tx: &Transaction, user: i64, verified: &str, device: &str, remember: bool, now: i64) -> Result<(String, UserInfo)> {
    let still = tx
        .query_row("SELECT 1 FROM users WHERE id = ?1 AND disabled = 0 AND password = ?2", params![user, verified], |_| Ok(()))
        .optional()
        .sql()?;
    if still.is_none() {
        return Err(bad_login());
    }
    let token = create_session(tx, user, device, remember, now)?;
    Ok((token, user_by_id(tx, user)?))
}

/// Stores a new password. Open reset links for the account end with the old one, and so do its
/// sessions, except `keep`.
fn store_password(tx: &Transaction, user: i64, hash: &str, end_sessions: bool, keep: Option<&[u8; 32]>) -> Result<()> {
    let name: String = tx.query_row("SELECT name_key FROM users WHERE id = ?1", [user], |r| r.get(0)).sql()?;
    drop_invites(tx, &name, Some(true))?;
    tx.execute("UPDATE users SET password = ?2 WHERE id = ?1", params![user, hash]).sql()?;
    if end_sessions {
        tx.execute("DELETE FROM tokens WHERE user_id = ?1 AND hash IS NOT ?2", params![user, keep.map(|h| &h[..])]).sql()?;
    }
    Ok(())
}

/// Changes a password by its owner. `verified`: the stored hash that matched the current password, or
/// None when the account had none; as in [`login`], that must still be so.
pub fn change_password(tx: &Transaction, user: i64, session: &[u8; 32], verified: Option<&str>, hash: &str) -> Result<()> {
    let stored: Option<String> = tx.query_row("SELECT password FROM users WHERE id = ?1", [user], |r| r.get(0)).sql()?;
    if stored.as_deref() != verified {
        return Err(bad_login());
    }
    store_password(tx, user, hash, true, Some(session))
}

/// Replaces a password without knowing the old one: for the owner of the data directory.
pub fn reset_password(tx: &Transaction, name: &str, hash: &str) -> Result<()> {
    let a = existing(tx, name)?;
    if a.disabled {
        return Err(revoked(&a.name));
    }
    store_password(tx, a.id, hash, true, None)
}

/// A new password does not give access back.
fn revoked(name: &str) -> AmbarError {
    AmbarError::new(Code::Forbidden, format!("{name}'s access was revoked.")).hint("A new invite gives it back: `ambar invite <name>`.")
}

/// Gives the host's own account its first password. Does nothing if it has one.
pub fn first_password(tx: &Transaction, name: &str, hash: &str) -> Result<()> {
    match account(tx, name)? {
        Some(a) if !a.disabled && a.password.is_none() => store_password(tx, a.id, hash, false, None),
        _ => Ok(()),
    }
}

/// The account of the person who owns the data directory: created as admin if there is none, and
/// given back if it was revoked. An active account stays as it is.
pub fn owner_account(tx: &Transaction, name: &str, password: Option<&str>, now: i64) -> Result<i64> {
    let name = check_name("user", name, 32)?;
    let id = match account(tx, &name)? {
        Some(a) if !a.disabled => a.id,
        Some(a) => {
            tx.execute("UPDATE users SET disabled = 0, role = 'admin' WHERE id = ?1", [a.id]).sql()?;
            a.id
        }
        None => insert_user(tx, &name, Role::Admin, now)?,
    };
    if let Some(hash) = password {
        store_password(tx, id, hash, false, None)?;
    }
    Ok(id)
}

fn insert_user(tx: &Transaction, name: &str, role: Role, now: i64) -> Result<i64> {
    tx.execute(
        "INSERT INTO users (name, name_key, role, created) VALUES (?1, ?2, ?3, ?4)",
        params![name, name_key(name), role_str(role), now],
    )
    .sql()?;
    Ok(tx.last_insert_rowid())
}

/// Whether taking this account's admin rights away would leave nobody with any.
fn is_last_admin(c: &Connection, a: &Account) -> Result<bool> {
    if a.role != Role::Admin || a.disabled {
        return Ok(false);
    }
    let others: i64 =
        c.query_row("SELECT count(*) FROM users WHERE role = 'admin' AND disabled = 0 AND id != ?1", [a.id], |r| r.get(0)).sql()?;
    Ok(others == 0)
}

fn last_admin(name: &str) -> AmbarError {
    AmbarError::invalid(format!("{name} is the only admin; the server needs one."))
        .hint("Make somebody else an admin first: `ambar role <name> admin`.")
}

pub fn set_role(tx: &Transaction, name: &str, role: Role) -> Result<UserInfo> {
    let a = existing(tx, name)?;
    if a.disabled {
        return Err(AmbarError::invalid(format!("{}'s access was revoked.", a.name))
            .hint("An invite gives it back, with the role it names: `ambar invite <name> --role member`."));
    }
    if role != Role::Admin && is_last_admin(tx, &a)? {
        return Err(last_admin(&a.name));
    }
    if a.role != role {
        // They carry the old role.
        drop_invites(tx, &name_key(&a.name), Some(false))?;
        tx.execute("UPDATE users SET role = ?2 WHERE id = ?1", params![a.id, role_str(role)]).sql()?;
    }
    user_by_id(tx, a.id)
}

pub const INVITE_DAYS: u32 = 7;

/// Stores a new invite and returns (code, name, expiry).
pub fn create_invite(tx: &Transaction, req: &InviteRequest, now: i64) -> Result<(String, String, i64)> {
    let name = check_name("user", &req.name, 32)?;
    let days = req.days.unwrap_or(INVITE_DAYS);
    if !(1..=365).contains(&days) {
        return Err(AmbarError::invalid("An invite must be valid for 1 to 365 days."));
    }
    let mut role = req.role;
    let account = if req.reset { Some(existing(tx, &name)?) } else { account(tx, &name)? };
    if let Some(a) = account.as_ref().filter(|a| a.disabled && req.reset) {
        return Err(revoked(&a.name));
    }
    if let Some(a) = account.filter(|a| !a.disabled) {
        if req.reset {
            // Only about the password.
            role = a.role;
        } else if a.role != role {
            // An invite for an active account adds a computer to it, so it must carry that account's role.
            return Err(AmbarError::new(
                Code::AlreadyExists,
                format!("{} already has an account, with the {} role.", a.name, role_str(a.role)),
            )
            .hint(format!(
                "Invite {} as {} to add another computer, pick another name, or change the role with `ambar role <name> admin|member|viewer`.",
                a.name,
                role_str(a.role)
            )));
        }
    }
    let code = random_hex(16);
    let expires = now + days as i64 * 86_400;
    tx.execute("DELETE FROM invites WHERE expires < ?1", [now]).sql()?;
    tx.execute(
        "INSERT INTO invites (hash, name, role, created, expires, reset) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![&secret_hash(&code)[..], name, role_str(role), now, expires, req.reset],
    )
    .sql()?;
    Ok((code, name, expires))
}

/// Deletes the open invites made out to a name: all of them, or only those that are (or are not) reset links.
fn drop_invites(tx: &Transaction, key: &str, resets: Option<bool>) -> Result<()> {
    let names: Vec<String> =
        tx.prepare("SELECT DISTINCT name FROM invites").sql()?.query_map([], |r| r.get(0)).sql()?.collect::<rusqlite::Result<_>>().sql()?;
    for n in names.iter().filter(|n| name_key(n) == key) {
        tx.execute("DELETE FROM invites WHERE name = ?1 AND (?2 IS NULL OR reset = ?2)", params![n, resets]).sql()?;
    }
    Ok(())
}

pub fn bad_invite() -> AmbarError {
    AmbarError::new(Code::Unauthorized, "This invite is not valid: it was already used, has expired or was mistyped.")
        .hint("Ask the server's admin for a new invite.")
}

/// What an invite and the chosen name lead to.
pub struct Joining {
    invite: [u8; 32],
    pub name: String,
    role: Role,
    reset: bool,
    account: Option<Account>,
}

impl Joining {
    /// The hash the given password must match. None: the password becomes the account's.
    pub fn must_match(&self) -> Option<&str> {
        self.account.as_ref().filter(|_| !self.reset).and_then(|a| a.password.as_deref())
    }
}

/// What came out of the password work between [`joining`] and [`join`].
pub enum Proof {
    /// The password matched this stored hash.
    Matched(String),
    /// The hash of the password to set.
    New(String),
}

/// Checks everything about a join but the password.
pub fn joining(c: &Connection, req: &JoinRequest, now: i64) -> Result<Joining> {
    let invite = secret_hash(&req.code);
    let found: Option<(String, String, i64, bool)> = c
        .query_row("SELECT name, role, expires, reset FROM invites WHERE hash = ?1", [&invite[..]], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .optional()
        .sql()?;
    let Some((invited, role, _, reset)) = found.filter(|i| i.2 >= now) else {
        return Err(bad_invite());
    };
    let role = parse_role(&role);
    let name = match req.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => check_name("user", n, 32)?,
        None => invited.clone(),
    };
    let own = name_key(&invited) == name_key(&name);
    if reset && !own {
        return Err(AmbarError::invalid(format!("This link is for a new password for {invited}, not for another account."))
            .hint("Use it without choosing another name."));
    }
    if !own && let Some(a) = account(c, &invited)? {
        // It would become a new account with this one's role, and a password of the finder's choice.
        return Err(AmbarError::invalid(format!("This invite adds a computer to the account {}, not to another one.", a.name))
            .hint("Use it without choosing another name, or ask the server's admin for an invite of your own."));
    }
    let account = account(c, &name)?;
    if reset && account.as_ref().is_none_or(|a| a.disabled) {
        return Err(bad_invite());
    }
    match &account {
        // An invite made out to exactly this name adds a computer to that account, provided it carries
        // the account's role (`create_invite` checks; the account may have been created, re-enabled or
        // changed since). A revoked account takes the role of an invite made after the revocation
        // (`revoke` deletes older ones). Any other invite cannot take an existing name.
        Some(a) if own => {
            // A reset link is only about the password.
            if !a.disabled && !reset && a.role != role {
                return Err(AmbarError::new(
                    Code::AlreadyExists,
                    format!(
                        "{} already has an account with the {} role; this invite is for the {} role.",
                        a.name,
                        role_str(a.role),
                        role_str(role)
                    ),
                )
                .hint("Ask the server's admin for a new invite."));
            }
        }
        Some(_) => {
            return Err(
                AmbarError::new(Code::AlreadyExists, format!("The name {name:?} is already taken.")).hint("Join with another name.")
            );
        }
        None => {}
    }
    let name = account.as_ref().map_or(name, |a| a.name.clone());
    Ok(Joining { invite, name, role, reset, account })
}

/// Redeems an invite. Returns the new token and the user. Nothing is used up unless it succeeds.
pub fn join(tx: &Transaction, req: &JoinRequest, proof: &Proof, now: i64) -> Result<(String, UserInfo)> {
    let j = joining(tx, req, now)?;
    // The password work took a while: what it was done for must still be what is stored.
    match (j.must_match(), proof) {
        (Some(stored), Proof::Matched(h)) if stored == h => {}
        (None, Proof::New(_)) => {}
        _ => return Err(bad_login()),
    }
    let user = match &j.account {
        None => insert_user(tx, &j.name, j.role, now)?,
        Some(a) => {
            if a.disabled {
                tx.execute("UPDATE users SET disabled = 0, role = ?2 WHERE id = ?1", params![a.id, role_str(j.role)]).sql()?;
            }
            a.id
        }
    };
    if let Proof::New(hash) = proof {
        store_password(tx, user, hash, j.reset, None)?;
    }
    tx.execute("DELETE FROM invites WHERE hash = ?1", [&j.invite[..]]).sql()?;
    let token = create_session(tx, user, &req.device, req.remember, now)?;
    Ok((token, user_by_id(tx, user)?))
}

/// Deletes the user's sessions, password and open invites, releases their locks and disables the account.
pub fn revoke(tx: &Transaction, by: i64, name: &str) -> Result<()> {
    let a = existing(tx, name)?;
    if a.id == by {
        return Err(AmbarError::invalid("You cannot revoke your own access."));
    }
    if is_last_admin(tx, &a)? {
        return Err(last_admin(&a.name));
    }
    tx.execute("DELETE FROM tokens WHERE user_id = ?1", [a.id]).sql()?;
    // Unused invites for this name would re-enable the account.
    drop_invites(tx, &name_key(&a.name), None)?;
    tx.execute(
        "UPDATE projects SET lock_version = lock_version + 1 WHERE id IN (SELECT DISTINCT project FROM locks WHERE user_id = ?1)",
        [a.id],
    )
    .sql()?;
    tx.execute("DELETE FROM locks WHERE user_id = ?1", [a.id]).sql()?;
    tx.execute("UPDATE users SET disabled = 1, password = NULL WHERE id = ?1", [a.id]).sql()?;
    Ok(())
}

// ───────────────────────────── projects ─────────────────────────────

const PROJECT_COLS: &str = "id, name, engine, lock_patterns, head, created, files, size";

fn project_row(r: &rusqlite::Row) -> rusqlite::Result<ProjectInfo> {
    let patterns: String = r.get(3)?;
    Ok(ProjectInfo {
        id: r.get(0)?,
        name: r.get(1)?,
        engine: parse_engine(&r.get::<_, String>(2)?),
        lock_patterns: serde_json::from_str(&patterns).unwrap_or_default(),
        head: u(r.get(4)?),
        created: r.get(5)?,
        files: u(r.get(6)?),
        size: u(r.get(7)?),
    })
}

pub fn no_project() -> AmbarError {
    AmbarError::new(Code::NotFound, "There is no such project on this server.")
}

pub fn project(c: &Connection, id: i64) -> Result<ProjectInfo> {
    c.prepare_cached(&format!("SELECT {PROJECT_COLS} FROM projects WHERE id = ?1"))
        .sql()?
        .query_row([id], project_row)
        .optional()
        .sql()?
        .ok_or_else(no_project)
}

pub fn projects(c: &Connection) -> Result<Vec<ProjectInfo>> {
    let mut st = c.prepare(&format!("SELECT {PROJECT_COLS} FROM projects ORDER BY name_key")).sql()?;
    st.query_map([], project_row).sql()?.collect::<rusqlite::Result<_>>().sql()
}

fn check_patterns(p: &[String]) -> Result<String> {
    if p.len() > 2000 || p.iter().any(|s| s.len() > 512) {
        return Err(AmbarError::invalid("Too many or too long lock patterns."));
    }
    rules::LockRules::new(p)?;
    Ok(serde_json::to_string(p).expect("strings serialise"))
}

fn name_taken(c: &Connection, key: &str, except: i64) -> Result<bool> {
    c.query_row("SELECT 1 FROM projects WHERE name_key = ?1 AND id != ?2", params![key, except], |_| Ok(()))
        .optional()
        .sql()
        .map(|r| r.is_some())
}

pub fn create_project(tx: &Transaction, req: &CreateProject, now: i64) -> Result<ProjectInfo> {
    let name = check_name("project", &req.name, 64)?;
    let patterns = check_patterns(&req.lock_patterns)?;
    if name_taken(tx, &name_key(&name), 0)? {
        return Err(AmbarError::new(Code::AlreadyExists, format!("A project named {name:?} already exists.")));
    }
    tx.execute(
        "INSERT INTO projects (name, name_key, engine, lock_patterns, created) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![name, name_key(&name), engine_str(req.engine), patterns, now],
    )
    .sql()?;
    project(tx, tx.last_insert_rowid())
}

pub fn update_project(tx: &Transaction, id: i64, req: &UpdateProject) -> Result<ProjectInfo> {
    project(tx, id)?;
    if let Some(n) = &req.name {
        let name = check_name("project", n, 64)?;
        if name_taken(tx, &name_key(&name), id)? {
            return Err(AmbarError::new(Code::AlreadyExists, format!("A project named {name:?} already exists.")));
        }
        tx.execute("UPDATE projects SET name = ?2, name_key = ?3 WHERE id = ?1", params![id, name, name_key(&name)]).sql()?;
    }
    if let Some(e) = req.engine {
        tx.execute("UPDATE projects SET engine = ?2 WHERE id = ?1", params![id, engine_str(e)]).sql()?;
    }
    if let Some(p) = &req.lock_patterns {
        tx.execute("UPDATE projects SET lock_patterns = ?2 WHERE id = ?1", params![id, check_patterns(p)?]).sql()?;
    }
    project(tx, id)
}

pub fn poll(c: &Connection, id: i64) -> Result<Poll> {
    c.prepare_cached("SELECT head, lock_version FROM projects WHERE id = ?1")
        .sql()?
        .query_row([id], |r| Ok(Poll { head: u(r.get(0)?), lock_version: u(r.get(1)?) }))
        .optional()
        .sql()?
        .ok_or_else(no_project)
}

// ───────────────────────────── files ─────────────────────────────

#[derive(Debug, Clone)]
struct Head {
    path: String,
    rev: u64,
    deleted: bool,
    file_id: String,
    size: u64,
}

fn head(c: &Connection, project: i64, key: &str) -> Result<Option<Head>> {
    c.prepare_cached("SELECT path, rev, deleted, file_id, size FROM heads WHERE project = ?1 AND path_key = ?2")
        .sql()?
        .query_row(params![project, key], |r| {
            Ok(Head { path: r.get(0)?, rev: u(r.get(1)?), deleted: r.get(2)?, file_id: r.get(3)?, size: u(r.get(4)?) })
        })
        .optional()
        .sql()
}

fn check_at(head: u64, at: Option<u64>) -> Result<u64> {
    match at {
        Some(a) if a > head => Err(AmbarError::new(Code::NotFound, format!("Change {a} does not exist yet."))),
        Some(a) => Ok(a),
        None => Ok(head),
    }
}

/// Files whose latest revision as of `at` is newer than `since`. Deletions only when `since > 0`.
pub fn tree(c: &Connection, project: i64, since: u64, at: Option<u64>) -> Result<Tree> {
    let head = poll(c, project)?.head;
    let at = check_at(head, at)?;
    let mut files = Vec::new();
    if since >= at {
        return Ok(Tree { at, files });
    }
    let live = if since == 0 { " AND deleted = 0" } else { "" };
    let row = |r: &rusqlite::Row| {
        let deleted: bool = r.get(2)?;
        Ok(FileHead { path: r.get(0)?, rev: u(r.get(1)?), deleted, file_id: r.get(3)?, size: u(r.get(4)?) })
    };
    if at == head {
        let sql = format!("SELECT path, rev, deleted, file_id, size FROM heads WHERE project = ?1 AND rev > ?2{live}");
        let mut st = c.prepare_cached(&sql).sql()?;
        for f in st.query_map(params![project, i(since)], row).sql()? {
            files.push(f.sql()?);
        }
    } else {
        // The latest revision ≤ at is > since exactly when some revision lies in (since, at].
        let sql = format!(
            "SELECT r.path, r.change, r.op = 2 AS deleted, r.file_id, r.size FROM revisions r \
             JOIN (SELECT path_key, MAX(change) AS c FROM revisions \
                   WHERE project = ?1 AND change > ?2 AND change <= ?3 GROUP BY path_key) m \
             ON r.project = ?1 AND r.change = m.c AND r.path_key = m.path_key{}",
            if since == 0 { " WHERE r.op != 2" } else { "" }
        );
        let mut st = c.prepare_cached(&sql).sql()?;
        for f in st.query_map(params![project, i(since), i(at)], row).sql()? {
            files.push(f.sql()?);
        }
    }
    Ok(Tree { at, files })
}

pub fn files(c: &Connection, project: i64, q: &FileQuery) -> Result<Vec<FileHead>> {
    let head = poll(c, project)?.head;
    let at = check_at(head, q.at)?;
    let mut st = c
        .prepare_cached(
            "SELECT path, change, op, file_id, size FROM revisions \
             WHERE project = ?1 AND path_key = ?2 AND change <= ?3 ORDER BY change DESC LIMIT 1",
        )
        .sql()?;
    q.paths
        .iter()
        .map(|p| {
            let path = paths::normalize(p)?;
            let found = st
                .query_row(params![project, paths::key(&path), i(at)], |r| {
                    Ok(FileHead {
                        path: r.get(0)?,
                        rev: u(r.get(1)?),
                        deleted: r.get::<_, i64>(2)? == 2,
                        file_id: r.get(3)?,
                        size: u(r.get(4)?),
                    })
                })
                .optional()
                .sql()?;
            Ok(found.unwrap_or(FileHead { path, rev: 0, deleted: false, file_id: String::new(), size: 0 }))
        })
        .collect()
}

/// Limit on the chunk references in one `manifests` reply, and so in one file (about 1 TiB at the
/// average chunk size): a file the server accepts can always be fetched.
pub const MAX_MANIFEST_CHUNKS: usize = 1_000_000;

pub fn manifests(c: &Connection, ids: &[String]) -> Result<Vec<Manifest>> {
    let mut st = c.prepare_cached("SELECT size, chunks FROM manifests WHERE file_id = ?1").sql()?;
    let mut total = 0;
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        chunk::parse_id(id)?;
        let (size, blob): (i64, Vec<u8>) = st
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .sql()?
            .ok_or_else(|| AmbarError::new(Code::NotFound, format!("File content {id} is not on the server.")))?;
        total += blob.len() / 36;
        if total > MAX_MANIFEST_CHUNKS && !out.is_empty() {
            return Err(AmbarError::invalid("Too many manifests in one request: ask for fewer at a time."));
        }
        out.push(manifest_from_row(id.clone(), size, &blob)?);
    }
    Ok(out)
}

pub fn missing_chunks(c: &Connection, ids: &[String]) -> Result<Vec<String>> {
    let mut st = c.prepare_cached("SELECT 1 FROM chunks WHERE id = ?1").sql()?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for s in ids {
        let id = chunk::parse_id(s)?;
        if seen.insert(id) && !st.exists([&id[..]]).sql()? {
            out.push(s.clone());
        }
    }
    Ok(out)
}

// ───────────────────────────── submit ─────────────────────────────

/// A request file that passed the checks that need no database.
#[derive(Debug)]
pub struct Prepared {
    pub path: String,
    pub key: String,
    pub op: FileOp,
    pub base_rev: u64,
    pub manifest: Option<Manifest>,
    pub moved_from: Option<String>,
}

fn problem(path: &str, code: Code, message: impl Into<String>) -> PathProblem {
    PathProblem { path: path.to_string(), code, message: message.into() }
}

/// Validates paths, duplicate keys and manifests. Returns the usable files and the problems.
pub fn prepare(files: Vec<SubmitFile>) -> (Vec<Prepared>, Vec<PathProblem>) {
    let mut out = Vec::with_capacity(files.len());
    let mut problems = Vec::new();
    let mut keys = HashMap::new();
    for f in files {
        let path = match paths::normalize(&f.path) {
            Ok(p) => p,
            Err(e) => {
                problems.push(problem(&f.path, Code::Invalid, e.message));
                continue;
            }
        };
        let key = paths::key(&path);
        if let Some(first) = keys.insert(key.clone(), path.clone()) {
            problems.push(problem(&path, Code::Invalid, format!("{first} and {path} are the same file; list it once.")));
            continue;
        }
        let moved_from = match f.moved_from.as_deref().map(paths::normalize).transpose() {
            Ok(m) => m,
            Err(e) => {
                problems.push(problem(&path, Code::Invalid, e.message));
                continue;
            }
        };
        let manifest = match (f.op, f.manifest) {
            (FileOp::Delete, _) => None,
            (_, None) => {
                problems.push(problem(&path, Code::Invalid, "The file's manifest is missing."));
                continue;
            }
            (_, Some(m)) if m.chunks.len() > MAX_MANIFEST_CHUNKS => {
                problems.push(problem(
                    &path,
                    Code::Invalid,
                    format!("The file has more than {MAX_MANIFEST_CHUNKS} chunks (about 1 TiB); split it into smaller files."),
                ));
                continue;
            }
            (_, Some(m)) => match chunk::check_manifest(&m) {
                Ok(()) => Some(m),
                Err(e) => {
                    problems.push(problem(&path, Code::Invalid, e.message));
                    continue;
                }
            },
        };
        out.push(Prepared { path, key, op: f.op, base_rev: f.base_rev, manifest, moved_from });
    }
    (out, problems)
}

/// Most relevant first: what the user must act on before anything else helps.
const PRIORITY: [Code; 6] = [Code::Invalid, Code::Locked, Code::Outdated, Code::AlreadyExists, Code::NotFound, Code::MissingChunks];

pub fn refuse(what: &str, problems: Vec<PathProblem>) -> AmbarError {
    let top = PRIORITY.into_iter().find(|c| problems.iter().any(|p| p.code == *c)).unwrap_or(Code::Invalid);
    let count = |c| problems.iter().filter(|p| p.code == c).count();
    let n = count(top);
    let files = |n| if n == 1 { "1 file".to_string() } else { format!("{n} files") };
    let (message, hint) = match top {
        Code::Locked => (format!("{} locked by someone else.", files(n)), "Wait for the lock to be released, or ask its owner."),
        Code::Outdated => (format!("{} changed on the server since your last sync.", files(n)), "Sync, then try again."),
        Code::AlreadyExists => (format!("{} clash with existing files or folders.", files(n)), "Rename the files concerned."),
        Code::NotFound => (format!("{} no longer exist on the server.", files(n)), "Sync, then try again."),
        Code::MissingChunks => (format!("Content of {} has not been uploaded yet.", files(n)), "Upload the missing chunks and retry."),
        _ => (format!("{} cannot be accepted.", files(n)), "Fix the files listed and try again."),
    };
    let others = problems.len() - n;
    let message = if others > 0 {
        format!("{what} refused: {message} ({others} more problems listed)")
    } else {
        format!("{what} refused: {message}")
    };
    AmbarError::new(top, message).hint(hint).paths(problems)
}

struct LockOwner {
    user_id: i64,
    workspace: String,
    user: String,
    device: String,
}

fn lock_owner(c: &Connection, project: i64, key: &str) -> Result<Option<LockOwner>> {
    c.prepare_cached(
        "SELECT l.user_id, l.workspace, u.name, l.device FROM locks l JOIN users u ON u.id = l.user_id \
         WHERE l.project = ?1 AND l.path_key = ?2",
    )
    .sql()?
    .query_row(params![project, key], |r| Ok(LockOwner { user_id: r.get(0)?, workspace: r.get(1)?, user: r.get(2)?, device: r.get(3)? }))
    .optional()
    .sql()
}

fn locked_message(o: &LockOwner, user: i64) -> String {
    if o.user_id == user {
        format!("You hold the lock in another workspace (on {}).", o.device)
    } else if o.device.is_empty() {
        format!("Locked by {}.", o.user)
    } else {
        format!("Locked by {} on {}.", o.user, o.device)
    }
}

/// Live head under `key`, from the database, memoised per transaction.
fn live_file(c: &Connection, project: i64, key: &str, memo: &mut HashMap<String, Option<String>>) -> Result<Option<String>> {
    if let Some(v) = memo.get(key) {
        return Ok(v.clone());
    }
    let v = head(c, project, key)?.filter(|h| !h.deleted).map(|h| h.path);
    memo.insert(key.to_string(), v.clone());
    Ok(v)
}

/// Raw length of each chunk the server trusts, memoised per transaction.
struct ChunkLens<'c> {
    query: rusqlite::CachedStatement<'c>,
    memo: HashMap<chunk::ChunkId, Option<u64>>,
}

impl<'c> ChunkLens<'c> {
    fn new(c: &'c Connection) -> Result<Self> {
        Ok(ChunkLens { query: c.prepare_cached("SELECT raw_len FROM chunks WHERE id = ?1").sql()?, memo: HashMap::new() })
    }

    /// What keeps the server from accepting `m`, if anything: chunks it lacks, or chunks whose
    /// length differs from the one the manifest claims (a manifest that cannot be rebuilt).
    fn problem(&mut self, m: &Manifest) -> Result<Option<(Code, String)>> {
        let (mut missing, mut wrong) = (0usize, 0usize);
        for c in &m.chunks {
            let id = chunk::parse_id(&c.id)?;
            let len = match self.memo.get(&id) {
                Some(len) => *len,
                None => {
                    let len = self.query.query_row([&id[..]], |r| r.get::<_, i64>(0)).optional().sql()?.map(u);
                    self.memo.insert(id, len);
                    len
                }
            };
            match len {
                None => missing += 1,
                Some(len) if len != u64::from(c.len) => wrong += 1,
                Some(_) => {}
            }
        }
        Ok(if wrong > 0 {
            Some((Code::Invalid, format!("{wrong} chunks of this file have another length on the server than the manifest says.")))
        } else if missing > 0 {
            Some((Code::MissingChunks, format!("{missing} chunks of this file are not on the server yet.")))
        } else {
            None
        })
    }
}

pub struct SubmitCtx<'a> {
    pub project: i64,
    pub user: i64,
    pub workspace: &'a str,
    pub message: &'a str,
    pub agent: Option<&'a str>,
    pub keep_locks: bool,
    pub nonce: &'a str,
}

/// The submit transaction (DESIGN §6). `problems` holds what `prepare` found; nothing is written
/// unless the list stays empty.
pub fn submit(tx: &Transaction, ctx: &SubmitCtx, files: &[Prepared], mut problems: Vec<PathProblem>, now: i64) -> Result<u64> {
    let SubmitCtx { project, user, workspace, .. } = *ctx;
    if let Some(change) = tx
        .query_row("SELECT change FROM nonces WHERE project = ?1 AND user_id = ?2 AND nonce = ?3", params![project, user, ctx.nonce], |r| {
            r.get::<_, i64>(0)
        })
        .optional()
        .sql()?
    {
        return Ok(u(change));
    }
    let current = poll(tx, project)?.head;

    let deleted: HashSet<&str> = files.iter().filter(|f| f.op == FileOp::Delete).map(|f| f.key.as_str()).collect();
    let written: HashSet<&str> = files.iter().filter(|f| f.op != FileOp::Delete).map(|f| f.key.as_str()).collect();
    let mut heads = Vec::with_capacity(files.len());
    let mut memo = HashMap::new();
    let mut known_manifests = HashSet::new();
    let mut chunks = ChunkLens::new(tx)?;
    let mut has_manifest = tx.prepare_cached("SELECT 1 FROM manifests WHERE file_id = ?1").sql()?;
    let mut under = tx
        .prepare_cached("SELECT path_key, path FROM heads WHERE project = ?1 AND path_key > ?2 AND path_key < ?3 AND deleted = 0")
        .sql()?;

    for f in files {
        let h = head(tx, project, &f.key)?;
        heads.push(h.clone());
        let p = |code, msg: String| problem(&f.path, code, msg);
        if let Some(o) = lock_owner(tx, project, &f.key)?
            && (o.user_id != user || o.workspace != workspace)
        {
            problems.push(p(Code::Locked, locked_message(&o, user)));
            continue;
        }
        let live = h.as_ref().filter(|h| !h.deleted);
        let rev = h.as_ref().map_or(0, |h| h.rev);
        match (f.op, live) {
            (FileOp::Delete, Some(l)) if f.base_rev != l.rev => {
                problems.push(p(Code::Outdated, format!("Revision {} is the latest; you have {}.", l.rev, f.base_rev)));
                continue;
            }
            (FileOp::Delete, Some(_)) => {}
            (FileOp::Delete, None) if f.base_rev != 0 && f.base_rev != rev => {
                problems.push(p(Code::Outdated, format!("The file was deleted in change {rev}.")));
                continue;
            }
            (FileOp::Delete, None) => {
                problems.push(p(Code::NotFound, "The file does not exist on the server.".into()));
                continue;
            }
            (_, Some(l)) if f.base_rev == 0 && l.path != f.path => {
                problems.push(p(Code::AlreadyExists, format!("{} already exists; names may not differ only in case.", l.path)));
                continue;
            }
            (_, Some(l)) if f.base_rev != l.rev => {
                let msg = if f.base_rev == 0 {
                    format!("Someone else added this file in change {}.", l.rev)
                } else {
                    format!("Revision {} is the latest; you have {}.", l.rev, f.base_rev)
                };
                problems.push(p(Code::Outdated, msg));
                continue;
            }
            (_, Some(_)) => {}
            (_, None) if f.base_rev != 0 && f.base_rev != rev => {
                problems.push(p(Code::Outdated, format!("The file was deleted in change {rev}.")));
                continue;
            }
            (_, None) => {}
        }
        let Some(m) = &f.manifest else { continue };

        // A file needs every parent to be a folder, and must not replace a folder that keeps files.
        let mut clash = None;
        let mut end = 0;
        while let Some(i) = f.key[end..].find('/') {
            let parent = &f.key[..end + i];
            end += i + 1;
            if written.contains(parent) {
                clash = Some(format!("{parent} is a file in the same change; it cannot also be a folder."));
            } else if !deleted.contains(parent)
                && let Some(existing) = live_file(tx, project, parent, &mut memo)?
            {
                clash = Some(format!("{existing} is a file on the server; it cannot also be a folder."));
            }
            if clash.is_some() {
                break;
            }
        }
        if clash.is_none() {
            let rows = under
                .query_map(params![project, format!("{}/", f.key), format!("{}0", f.key)], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .sql()?;
            for row in rows {
                let (k, path) = row.sql()?;
                if !deleted.contains(k.as_str()) {
                    clash = Some(format!("{} is a folder on the server (it holds {path}).", f.path));
                    break;
                }
            }
        }
        if let Some(msg) = clash {
            problems.push(p(Code::AlreadyExists, msg));
            continue;
        }

        if known_manifests.contains(&m.file_id) || has_manifest.exists([&m.file_id]).sql()? {
            known_manifests.insert(m.file_id.clone());
            continue;
        }
        if let Some((code, msg)) = chunks.problem(m)? {
            problems.push(p(code, msg));
        }
    }
    if !problems.is_empty() {
        return Err(refuse("Submit", problems));
    }
    if files.is_empty() {
        return Err(AmbarError::new(Code::NothingToSubmit, "There is nothing to submit."));
    }

    let change = current + 1;
    tx.execute(
        "INSERT INTO changes (project, change, user_id, agent, message, time, files) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![project, i(change), user, ctx.agent, ctx.message, now, files.len() as i64],
    )
    .sql()?;
    let mut add_rev = tx
        .prepare_cached(
            "INSERT INTO revisions (project, change, path_key, path, op, file_id, size, prev_rev, prev_file_id, moved_from) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )
        .sql()?;
    let mut set_head = tx
        .prepare_cached(
            "INSERT OR REPLACE INTO heads (project, path_key, path, rev, deleted, file_id, size) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )
        .sql()?;
    let mut add_manifest = tx.prepare_cached("INSERT OR IGNORE INTO manifests (file_id, size, chunks) VALUES (?1, ?2, ?3)").sql()?;
    let mut unlock =
        tx.prepare_cached("DELETE FROM locks WHERE project = ?1 AND path_key = ?2 AND user_id = ?3 AND workspace = ?4").sql()?;
    let (mut files_delta, mut size_delta, mut released) = (0i64, 0i64, 0usize);
    for (f, h) in files.iter().zip(&heads) {
        let live = h.as_ref().filter(|h| !h.deleted);
        let op = match (f.op, live) {
            (FileOp::Delete, _) => FileOp::Delete,
            (_, Some(_)) => FileOp::Edit,
            (_, None) => FileOp::Add,
        };
        let (file_id, size) = f.manifest.as_ref().map_or((String::new(), 0), |m| (m.file_id.clone(), m.size));
        if let Some(m) = &f.manifest
            && !known_manifests.contains(&m.file_id)
        {
            add_manifest.execute(params![m.file_id, i(m.size), encode_chunks(m)?]).sql()?;
            known_manifests.insert(m.file_id.clone());
        }
        add_rev
            .execute(params![
                project,
                i(change),
                f.key,
                f.path,
                op_code(op),
                file_id,
                i(size),
                i(h.as_ref().map_or(0, |h| h.rev)),
                h.as_ref().map_or("", |h| h.file_id.as_str()),
                f.moved_from,
            ])
            .sql()?;
        set_head.execute(params![project, f.key, f.path, i(change), op == FileOp::Delete, file_id, i(size)]).sql()?;
        files_delta += i64::from(op != FileOp::Delete) - i64::from(live.is_some());
        size_delta += i(size) - live.map_or(0, |l| i(l.size));
        if !ctx.keep_locks {
            released += unlock.execute(params![project, f.key, user, workspace]).sql()?;
        }
    }
    tx.execute(
        "UPDATE projects SET head = ?2, files = files + ?3, size = size + ?4, lock_version = lock_version + ?5 WHERE id = ?1",
        params![project, i(change), files_delta, size_delta, i64::from(released > 0)],
    )
    .sql()?;
    tx.execute(
        "INSERT INTO nonces (project, user_id, nonce, change) VALUES (?1, ?2, ?3, ?4)",
        params![project, user, ctx.nonce, i(change)],
    )
    .sql()?;
    Ok(change)
}

// ───────────────────────────── history ─────────────────────────────

fn change_info(r: &rusqlite::Row) -> rusqlite::Result<ChangeInfo> {
    Ok(ChangeInfo { change: u(r.get(0)?), user: r.get(1)?, agent: r.get(2)?, message: r.get(3)?, time: r.get(4)?, files: u(r.get(5)?) })
}

pub fn history(c: &Connection, project: i64, path: Option<&str>, before: Option<u64>, limit: Option<u64>) -> Result<Vec<ChangeInfo>> {
    poll(c, project)?;
    let before = i(before.unwrap_or(u64::MAX));
    let limit = i(limit.unwrap_or(100).clamp(1, 10_000));
    let cols = "c.change, u.name, c.agent, c.message, c.time, c.files";
    match path.filter(|p| !p.is_empty()) {
        Some(p) => {
            let key = paths::key(&paths::normalize(p)?);
            let mut st = c
                .prepare_cached(&format!(
                    "SELECT {cols} FROM revisions r JOIN changes c ON c.project = r.project AND c.change = r.change \
                     JOIN users u ON u.id = c.user_id WHERE r.project = ?1 AND r.path_key = ?2 AND r.change < ?3 \
                     ORDER BY r.change DESC LIMIT ?4"
                ))
                .sql()?;
            st.query_map(params![project, key, before, limit], change_info).sql()?.collect::<rusqlite::Result<_>>().sql()
        }
        None => {
            let mut st = c
                .prepare_cached(&format!(
                    "SELECT {cols} FROM changes c JOIN users u ON u.id = c.user_id \
                     WHERE c.project = ?1 AND c.change < ?2 ORDER BY c.change DESC LIMIT ?3"
                ))
                .sql()?;
            st.query_map(params![project, before, limit], change_info).sql()?.collect::<rusqlite::Result<_>>().sql()
        }
    }
}

pub fn change_paths(c: &Connection, project: i64, n: u64, most: u64) -> Result<Vec<String>> {
    let mut st = c.prepare_cached("SELECT path FROM revisions WHERE project = ?1 AND change = ?2 ORDER BY path_key LIMIT ?3").sql()?;
    st.query_map(params![project, i(n), i(most)], |r| r.get(0)).sql()?.collect::<rusqlite::Result<_>>().sql()
}

pub fn change(c: &Connection, project: i64, n: u64) -> Result<ChangeDetail> {
    poll(c, project)?;
    let info = c
        .query_row(
            "SELECT c.change, u.name, c.agent, c.message, c.time, c.files FROM changes c JOIN users u ON u.id = c.user_id \
             WHERE c.project = ?1 AND c.change = ?2",
            params![project, i(n)],
            change_info,
        )
        .optional()
        .sql()?
        .ok_or_else(|| AmbarError::new(Code::NotFound, format!("Change {n} does not exist.")))?;
    let mut st = c
        .prepare_cached(
            "SELECT path, op, file_id, size, prev_rev, prev_file_id, moved_from FROM revisions \
             WHERE project = ?1 AND change = ?2 ORDER BY path_key",
        )
        .sql()?;
    let changed = st
        .query_map(params![project, i(n)], |r| {
            Ok(ChangedFile {
                path: r.get(0)?,
                op: parse_op(r.get(1)?),
                file_id: r.get(2)?,
                size: u(r.get(3)?),
                prev_rev: u(r.get(4)?),
                prev_file_id: r.get(5)?,
                moved_from: r.get(6)?,
            })
        })
        .sql()?
        .collect::<rusqlite::Result<_>>()
        .sql()?;
    Ok(ChangeDetail { info, changed })
}

// ───────────────────────────── locks ─────────────────────────────

pub fn locks(c: &Connection, project: i64) -> Result<Vec<LockInfo>> {
    poll(c, project)?;
    let mut st = c
        .prepare_cached(
            "SELECT l.path, u.name, l.workspace, l.device, l.agent, l.since FROM locks l JOIN users u ON u.id = l.user_id \
             WHERE l.project = ?1 ORDER BY l.path_key",
        )
        .sql()?;
    st.query_map([project], |r| {
        Ok(LockInfo { path: r.get(0)?, user: r.get(1)?, workspace: r.get(2)?, device: r.get(3)?, agent: r.get(4)?, since: r.get(5)? })
    })
    .sql()?
    .collect::<rusqlite::Result<_>>()
    .sql()
}

pub fn check_workspace(ws: &str) -> Result<()> {
    if ws.is_empty() || ws.len() > 128 || ws.chars().any(char::is_control) {
        return Err(AmbarError::invalid("Missing or malformed workspace id."));
    }
    Ok(())
}

pub fn lock(tx: &Transaction, project: i64, user: i64, req: &LockRequest, now: i64) -> Result<LockReply> {
    check_workspace(&req.workspace)?;
    poll(tx, project)?;
    let device = label(&req.device, 64);
    let agent = req.agent.as_deref().map(|a| label(a, 64)).filter(|a| !a.is_empty());
    let mut reply = LockReply::default();
    let mut taken = 0;
    let mut seen = HashSet::new();
    for f in &req.files {
        let path = match paths::normalize(&f.path) {
            Ok(p) => p,
            Err(e) => {
                reply.denied.push(problem(&f.path, Code::Invalid, e.message));
                continue;
            }
        };
        let key = paths::key(&path);
        if !seen.insert(key.clone()) {
            continue;
        }
        if let Some(o) = lock_owner(tx, project, &key)? {
            if o.user_id == user && o.workspace == req.workspace {
                reply.granted.push(path);
            } else {
                reply.denied.push(problem(&path, Code::Locked, locked_message(&o, user)));
            }
            continue;
        }
        let h = head(tx, project, &key)?;
        let ok = match h.as_ref() {
            Some(h) if !h.deleted => f.base_rev == h.rev,
            Some(h) => f.base_rev == 0 || f.base_rev == h.rev,
            None => f.base_rev == 0,
        };
        if !ok {
            let rev = h.as_ref().map_or(0, |h| h.rev);
            reply.denied.push(problem(&path, Code::Outdated, format!("Revision {rev} is the latest; you have {}.", f.base_rev)));
            continue;
        }
        tx.execute(
            "INSERT INTO locks (project, path_key, path, user_id, workspace, device, agent, since) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![project, key, path, user, req.workspace, device, agent, now],
        )
        .sql()?;
        taken += 1;
        reply.granted.push(path);
    }
    if taken > 0 {
        tx.execute("UPDATE projects SET lock_version = lock_version + 1 WHERE id = ?1", [project]).sql()?;
    }
    Ok(reply)
}

pub fn unlock(tx: &Transaction, project: i64, user: &AuthUser, req: &UnlockRequest) -> Result<LockReply> {
    check_workspace(&req.workspace)?;
    poll(tx, project)?;
    let mut reply = LockReply::default();
    let mut released = 0;
    for p in &req.paths {
        let path = match paths::normalize(p) {
            Ok(p) => p,
            Err(e) => {
                reply.denied.push(problem(p, Code::Invalid, e.message));
                continue;
            }
        };
        let key = paths::key(&path);
        match lock_owner(tx, project, &key)? {
            // `force` covers your own lock on another computer (a lost laptop); the rest is for admins.
            Some(o) if req.force && o.user_id != user.id && user.role != Role::Admin => {
                reply.denied.push(problem(&path, Code::Forbidden, "Only an admin can release someone else's lock."));
            }
            Some(o) if (o.user_id == user.id && o.workspace == req.workspace) || req.force => {
                released += tx.execute("DELETE FROM locks WHERE project = ?1 AND path_key = ?2", params![project, key]).sql()?;
                reply.granted.push(path);
            }
            Some(o) => reply.denied.push(problem(&path, Code::Locked, locked_message(&o, user.id))),
            None => reply.granted.push(path),
        }
    }
    if released > 0 {
        tx.execute("UPDATE projects SET lock_version = lock_version + 1 WHERE id = ?1", [project]).sql()?;
    }
    Ok(reply)
}

// ───────────────────────────── shelves ─────────────────────────────

pub fn shelve(tx: &Transaction, project: i64, user: i64, req: &ShelveRequest, now: i64) -> Result<ShelfInfo> {
    poll(tx, project)?;
    let (files, mut problems) = prepare(req.files.clone());
    let mut has_manifest = tx.prepare_cached("SELECT 1 FROM manifests WHERE file_id = ?1").sql()?;
    let mut chunks = ChunkLens::new(tx)?;
    for f in &files {
        let Some(m) = &f.manifest else { continue };
        if has_manifest.exists([&m.file_id]).sql()? {
            continue;
        }
        if let Some((code, msg)) = chunks.problem(m)? {
            problems.push(problem(&f.path, code, msg));
        }
    }
    if !problems.is_empty() {
        return Err(refuse("Shelve", problems));
    }
    if files.is_empty() {
        return Err(AmbarError::new(Code::NothingToSubmit, "There is nothing to shelve."));
    }
    let agent = req.agent.as_deref().map(|a| label(a, 64)).filter(|a| !a.is_empty());
    tx.execute(
        "INSERT INTO shelves (project, user_id, agent, message, time, files) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![project, user, agent, req.message, now, files.len() as i64],
    )
    .sql()?;
    let id = tx.last_insert_rowid();
    let mut add_manifest = tx.prepare_cached("INSERT OR IGNORE INTO manifests (file_id, size, chunks) VALUES (?1, ?2, ?3)").sql()?;
    let mut add_file = tx
        .prepare_cached("INSERT INTO shelf_files (shelf, path, op, base_rev, file_id, moved_from) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")
        .sql()?;
    for f in &files {
        if let Some(m) = &f.manifest {
            add_manifest.execute(params![m.file_id, i(m.size), encode_chunks(m)?]).sql()?;
        }
        add_file.execute(params![id, f.path, op_code(f.op), i(f.base_rev), f.manifest.as_ref().map(|m| &m.file_id), f.moved_from]).sql()?;
    }
    shelf_info(tx, project, id)
}

const SHELF_COLS: &str = "s.id, u.name, s.agent, s.message, s.time, s.files";

fn shelf_row(r: &rusqlite::Row) -> rusqlite::Result<ShelfInfo> {
    Ok(ShelfInfo { id: r.get(0)?, user: r.get(1)?, agent: r.get(2)?, message: r.get(3)?, time: r.get(4)?, files: u(r.get(5)?) })
}

fn no_shelf(id: i64) -> AmbarError {
    AmbarError::new(Code::NotFound, format!("Shelf {id} does not exist."))
}

pub fn shelf_info(c: &Connection, project: i64, id: i64) -> Result<ShelfInfo> {
    c.query_row(
        &format!("SELECT {SHELF_COLS} FROM shelves s JOIN users u ON u.id = s.user_id WHERE s.project = ?1 AND s.id = ?2"),
        params![project, id],
        shelf_row,
    )
    .optional()
    .sql()?
    .ok_or_else(|| no_shelf(id))
}

pub fn shelves(c: &Connection, project: i64) -> Result<Vec<ShelfInfo>> {
    poll(c, project)?;
    let mut st = c
        .prepare(&format!("SELECT {SHELF_COLS} FROM shelves s JOIN users u ON u.id = s.user_id WHERE s.project = ?1 ORDER BY s.id DESC"))
        .sql()?;
    st.query_map([project], shelf_row).sql()?.collect::<rusqlite::Result<_>>().sql()
}

pub fn shelf(c: &Connection, project: i64, id: i64) -> Result<ShelfDetail> {
    let info = shelf_info(c, project, id)?;
    let mut st = c
        .prepare(
            "SELECT f.path, f.op, f.base_rev, f.moved_from, m.file_id, m.size, m.chunks FROM shelf_files f \
             LEFT JOIN manifests m ON m.file_id = f.file_id WHERE f.shelf = ?1 ORDER BY f.path",
        )
        .sql()?;
    let rows = st
        .query_map([id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<i64>>(5)?,
                r.get::<_, Option<Vec<u8>>>(6)?,
            ))
        })
        .sql()?;
    let mut changed = Vec::new();
    for row in rows {
        let (path, op, base_rev, moved_from, file_id, size, blob) = row.sql()?;
        let manifest = match (file_id, size, blob) {
            (Some(id), Some(size), Some(blob)) => Some(manifest_from_row(id, size, &blob)?),
            _ => None,
        };
        changed.push(SubmitFile { path, op: parse_op(op), base_rev: u(base_rev), manifest, moved_from });
    }
    Ok(ShelfDetail { info, changed })
}

pub fn delete_shelf(tx: &Transaction, project: i64, user: &AuthUser, id: i64) -> Result<()> {
    let owner: i64 = tx
        .query_row("SELECT user_id FROM shelves WHERE project = ?1 AND id = ?2", params![project, id], |r| r.get(0))
        .optional()
        .sql()?
        .ok_or_else(|| no_shelf(id))?;
    if owner != user.id && user.role != Role::Admin {
        return Err(AmbarError::new(Code::Forbidden, "Only the shelf's owner or an admin can delete it."));
    }
    tx.execute("DELETE FROM shelf_files WHERE shelf = ?1", [id]).sql()?;
    tx.execute("DELETE FROM shelves WHERE id = ?1", [id]).sql()?;
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    /// A fresh database of the version before accounts, as its server left it.
    pub fn v1(path: &Path) -> Connection {
        let mut c = connect(path).unwrap();
        assert!(migrate(&mut c, &[SCHEMA_V1], None).unwrap());
        assert_eq!(version(&c).unwrap(), 1);
        c
    }

    fn open() -> (tempfile::TempDir, Db) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("ambar.db")).unwrap();
        (dir, db)
    }

    fn invite(db: &Db, name: &str, role: Role, reset: bool) -> String {
        db.write(|tx| create_invite(tx, &InviteRequest { name: name.into(), role, days: None, reset }, NOW)).unwrap().0
    }

    fn request(code: &str) -> JoinRequest {
        JoinRequest { code: code.into(), name: None, password: None, remember: true, device: "pc".into(), protocol: PROTOCOL_VERSION }
    }

    fn join_new(db: &Db, name: &str, role: Role, hash: &str) -> (i64, String) {
        let code = invite(db, name, role, false);
        let token = db.write(|tx| join(tx, &request(&code), &Proof::New(hash.into()), NOW)).unwrap().0;
        (db.read(|c| account(c, name)).unwrap().unwrap().id, token)
    }

    fn signed_in(db: &Db, token: &str) -> bool {
        db.read(|c| auth(c, &secret_hash(token), NOW)).unwrap().is_some()
    }

    fn code_of<T>(r: Result<T>) -> Code {
        r.err().expect("must fail").code
    }

    /// The password work happens before the transaction; what it was done for may be gone by then.
    #[test]
    fn a_proof_is_worth_nothing_once_the_account_changed() {
        let (_dir, db) = open();
        let (boss, _) = join_new(&db, "Boss", Role::Admin, "boss-hash");
        let (ali, _) = join_new(&db, "Ali", Role::Member, "h1");
        let sign_in = |hash: &str| db.write(|tx| login(tx, ali, hash, "pc", true, NOW)).map(|r| r.0);
        let session = sign_in("h1").unwrap();
        let key = secret_hash(&session);

        // Password changed meanwhile: for signing in, for changing it, and for an invite.
        let code = invite(&db, "ali", Role::Member, false);
        db.write(|tx| change_password(tx, ali, &key, Some("h1"), "h2")).unwrap();
        assert_eq!(code_of(sign_in("h1")), Code::BadLogin);
        assert_eq!(code_of(db.write(|tx| change_password(tx, ali, &key, Some("h1"), "h3"))), Code::BadLogin);
        assert_eq!(code_of(db.write(|tx| change_password(tx, ali, &key, None, "h3"))), Code::BadLogin);
        assert_eq!(code_of(db.write(|tx| join(tx, &request(&code), &Proof::Matched("h1".into()), NOW))), Code::BadLogin);
        // A new password was worked out for an account that has got one since.
        assert_eq!(code_of(db.write(|tx| join(tx, &request(&code), &Proof::New("mine".into()), NOW))), Code::BadLogin);
        // None of it used the invite up.
        db.write(|tx| join(tx, &request(&code), &Proof::Matched("h2".into()), NOW)).unwrap();

        // Revoked meanwhile.
        db.write(|tx| revoke(tx, boss, "ALI")).unwrap();
        assert_eq!(code_of(sign_in("h2")), Code::BadLogin);
        assert!(!signed_in(&db, &session));
        let stored = db.read(|c| account(c, "ali")).unwrap().unwrap();
        assert!(stored.disabled && stored.password.is_none());
    }

    #[test]
    fn a_new_password_voids_open_reset_links() {
        let (_dir, db) = open();
        let (ali, token) = join_new(&db, "Ali", Role::Member, "h1");
        let old_reset = invite(&db, "ALI", Role::Admin, true);
        let plain = invite(&db, "Ali", Role::Member, false);
        let other = invite(&db, "Veli", Role::Member, false);
        db.write(|tx| change_password(tx, ali, &secret_hash(&token), Some("h1"), "h2")).unwrap();
        assert_eq!(code_of(db.write(|tx| join(tx, &request(&old_reset), &Proof::New("x".into()), NOW))), Code::Unauthorized);
        db.write(|tx| join(tx, &request(&plain), &Proof::Matched("h2".into()), NOW)).unwrap();
        db.write(|tx| join(tx, &request(&other), &Proof::New("v".into()), NOW)).unwrap();
        // A reset link keeps the account's role whatever it was asked to carry, and ends every other session.
        let reset = invite(&db, "ali", Role::Admin, true);
        let (fresh, user) = db.write(|tx| join(tx, &request(&reset), &Proof::New("h3".into()), NOW)).unwrap();
        assert_eq!(user.role, Role::Member);
        assert!(signed_in(&db, &fresh) && !signed_in(&db, &token));
        assert_eq!(db.read(|c| sessions(c, Some(ali), &secret_hash(&fresh), NOW)).unwrap().len(), 1);
    }

    /// "Add my laptop" carries the role of the account: under another name it would be a new account
    /// with that role and a password of the finder's choice.
    #[test]
    fn an_invite_for_an_account_is_for_that_account_only() {
        let (_dir, db) = open();
        let (boss, _) = join_new(&db, "Boss", Role::Admin, "h");
        join_new(&db, "Ali", Role::Admin, "h1");
        let as_eve = |code: &str| {
            let req = JoinRequest { name: Some("Eve".into()), ..request(code) };
            db.write(|tx| join(tx, &req, &Proof::New("mine".into()), NOW))
        };
        let laptop = invite(&db, "ali", Role::Admin, false);
        assert_eq!(code_of(as_eve(&laptop)), Code::Invalid);
        // Not used up by that, and the name may be typed as one likes.
        let req = JoinRequest { name: Some(" ALI ".into()), ..request(&laptop) };
        assert_eq!(db.write(|tx| join(tx, &req, &Proof::Matched("h1".into()), NOW)).unwrap().1.name, "Ali");

        // The same for an invite from before the account existed, and for one that gives access back.
        let early = [invite(&db, "Veli", Role::Admin, false), invite(&db, "Veli", Role::Admin, false)];
        db.write(|tx| join(tx, &request(&early[0]), &Proof::New("v".into()), NOW)).unwrap();
        assert_eq!(code_of(as_eve(&early[1])), Code::Invalid);
        db.write(|tx| revoke(tx, boss, "Veli")).unwrap();
        let back = invite(&db, "Veli", Role::Admin, false);
        assert_eq!(code_of(as_eve(&back)), Code::Invalid);
        assert!(db.read(|c| account(c, "Eve")).unwrap().is_none());
        // A name nobody has yet stays a suggestion.
        let open = invite(&db, "Sam", Role::Member, false);
        assert_eq!(as_eve(&open).unwrap().1.name, "Eve");
    }

    #[test]
    fn a_role_change_drops_open_invites_but_not_a_reset_link() {
        let (_dir, db) = open();
        join_new(&db, "Boss", Role::Admin, "h");
        join_new(&db, "Ali", Role::Admin, "h1");
        let laptop = invite(&db, "Ali", Role::Admin, false);
        let reset = invite(&db, "Ali", Role::Viewer, true);
        // No change: nothing to drop.
        db.write(|tx| set_role(tx, "ali", Role::Admin)).unwrap();
        assert!(db.read(|c| joining(c, &request(&laptop), NOW)).is_ok());
        db.write(|tx| set_role(tx, "ali", Role::Member)).unwrap();
        // Not even once the role is back.
        db.write(|tx| set_role(tx, "ali", Role::Admin)).unwrap();
        assert_eq!(code_of(db.read(|c| joining(c, &request(&laptop), NOW))), Code::Unauthorized);
        db.write(|tx| set_role(tx, "ali", Role::Viewer)).unwrap();
        let (_, user) = db.write(|tx| join(tx, &request(&reset), &Proof::New("h2".into()), NOW)).unwrap();
        assert_eq!((user.name.as_str(), user.role), ("Ali", Role::Viewer));
    }

    #[test]
    fn a_reset_link_never_gives_access_back() {
        let (_dir, db) = open();
        let (boss, _) = join_new(&db, "Boss", Role::Admin, "h");
        join_new(&db, "Ali", Role::Viewer, "h1");
        db.write(|tx| revoke(tx, boss, "Ali")).unwrap();
        let req = InviteRequest { name: "ali".into(), role: Role::Admin, days: None, reset: true };
        let e = db.write(|tx| create_invite(tx, &req, NOW)).expect_err("must fail");
        assert_eq!(e.code, Code::Forbidden);
        assert!(e.hint.unwrap().contains("ambar invite"));
        // One that is there all the same, from a version that made them.
        db.write(|tx| {
            tx.execute(
                "INSERT INTO invites (hash, name, role, created, expires, reset) VALUES (?1, 'Ali', 'admin', ?2, ?2 + 99, 1)",
                params![&secret_hash("old")[..], NOW],
            )
            .sql()
        })
        .unwrap();
        assert_eq!(code_of(db.write(|tx| join(tx, &request("old"), &Proof::New("x".into()), NOW))), Code::Unauthorized);
        assert!(db.read(|c| account(c, "Ali")).unwrap().unwrap().disabled);
    }

    #[test]
    fn a_first_password_voids_open_reset_links() {
        let (_dir, db) = open();
        db.write(|tx| owner_account(tx, "Boss", None, NOW)).unwrap();
        let (reset, laptop) = (invite(&db, "Boss", Role::Admin, true), invite(&db, "Boss", Role::Admin, false));
        db.write(|tx| first_password(tx, " BOSS", "h1")).unwrap();
        assert_eq!(code_of(db.read(|c| joining(c, &request(&reset), NOW))), Code::Unauthorized);
        assert_eq!(db.read(|c| joining(c, &request(&laptop), NOW)).unwrap().must_match(), Some("h1"));
        // It changes nothing for an account that has a password.
        let reset = invite(&db, "Boss", Role::Admin, true);
        db.write(|tx| first_password(tx, "Boss", "h2")).unwrap();
        assert_eq!(db.read(|c| account(c, "boss")).unwrap().unwrap().password.as_deref(), Some("h1"));
        assert!(db.read(|c| joining(c, &request(&reset), NOW)).is_ok());
    }

    #[test]
    fn sessions_end_and_are_extended_by_use() {
        let (_dir, db) = open();
        let (ali, _) = join_new(&db, "Ali", Role::Member, "h");
        let start = |remember| secret_hash(&db.write(|tx| create_session(tx, ali, " ", remember, NOW)).unwrap());
        let expires = |hash: &[u8; 32]| db.read(|c| session(c, hash)).unwrap().map(|u| (u.session.last_seen, u.session.expires));
        let touch = |hash: &[u8; 32], now| db.write(|tx| touch_session(tx, hash, now)).unwrap();
        let (long, short) = (start(true), start(false));
        assert_eq!(expires(&long), Some((NOW, NOW + 30 * 86_400)));
        assert_eq!(expires(&short), Some((NOW, NOW + 12 * 3600)));
        // At most one write an hour.
        for h in [&long, &short] {
            let before = expires(h);
            touch(h, NOW + 3599);
            assert_eq!(expires(h), before);
            touch(h, NOW + 3600);
        }
        assert_eq!(expires(&long), Some((NOW + 3600, NOW + 3600 + 30 * 86_400)));
        assert_eq!(expires(&short), Some((NOW + 3600, NOW + 12 * 3600)), "used, but not extended");
        // Over: neither accepted nor brought back.
        let end = NOW + 12 * 3600;
        assert!(db.read(|c| auth(c, &short, end - 1)).unwrap().is_some());
        assert!(db.read(|c| auth(c, &short, end)).unwrap().is_none());
        touch(&short, end);
        assert!(db.read(|c| auth(c, &short, end)).unwrap().is_none());
        db.write(|tx| drop_expired_sessions(tx, end)).unwrap();
        assert!(expires(&short).is_none() && expires(&long).is_some());
    }

    #[test]
    fn the_last_admin_stays() {
        let (_dir, db) = open();
        let (boss, _) = join_new(&db, "Boss", Role::Admin, "h");
        let (_, _) = join_new(&db, "Ali", Role::Member, "h");
        let role = |name: &str, role| db.write(|tx| set_role(tx, name, role));
        assert_eq!(code_of(role("Boss", Role::Member)), Code::Invalid);
        assert_eq!(role("Boss", Role::Admin).unwrap().role, Role::Admin);
        assert_eq!(code_of(db.write(|tx| revoke(tx, -1, "Boss"))), Code::Invalid);
        assert_eq!(role("ALI", Role::Admin).unwrap().role, Role::Admin);
        // A revoked admin does not count.
        db.write(|tx| revoke(tx, boss, "Ali")).unwrap();
        assert_eq!(code_of(role("Boss", Role::Viewer)), Code::Invalid);
        assert_eq!(code_of(role("Ali", Role::Member)), Code::Invalid);
        assert_eq!(code_of(role("Nobody", Role::Member)), Code::NotFound);
    }

    #[test]
    fn an_interrupted_upgrade_keeps_the_first_good_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ambar.db");
        let copies = || {
            let mut v: Vec<String> = std::fs::read_dir(dir.path())
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .filter(|n| n.contains("before"))
                .collect();
            v.sort();
            v
        };
        let c = v1(&path);
        c.execute("INSERT INTO users (name, name_key, role, created) VALUES ('Boss', 'boss', 'admin', 1)", []).unwrap();

        // The copy cannot be made: nothing changes.
        let blocker = dir.path().join("tmp");
        std::fs::write(&blocker, b"not a folder").unwrap();
        let e = Db::open(&path).err().expect("no copy, no upgrade");
        assert!(e.message.contains("nothing was changed"), "{}", e.message);
        assert_eq!(version(&c).unwrap(), 1);
        std::fs::remove_file(&blocker).unwrap();

        // Copied, then interrupted before the upgrade: the next start uses that copy.
        copy_before_upgrade(&c, &path, 2).unwrap();
        let copy = dir.path().join("ambar.db.before-v2");
        let written = std::fs::metadata(&copy).unwrap().modified().unwrap();
        copy_before_upgrade(&c, &path, 2).unwrap();
        assert_eq!(copies(), ["ambar.db.before-v2"]);
        assert_eq!(std::fs::metadata(&copy).unwrap().modified().unwrap(), written);

        // The old version went on working after that: its state gets a copy too, the first one stays.
        c.execute("INSERT INTO projects (name, name_key, engine, lock_patterns, head, created) VALUES ('G', 'g', 'other', '[]', 7, 1)", [])
            .unwrap();
        drop(c);
        drop(Db::open(&path).unwrap());
        assert_eq!(copies().len(), 2, "{:?}", copies());
        assert_eq!(std::fs::metadata(&copy).unwrap().modified().unwrap(), written);
        // Upgraded: opening again copies nothing.
        drop(Db::open(&path).unwrap());
        assert_eq!(copies().len(), 2);

        // Nothing else is left behind.
        assert!(std::fs::read_dir(dir.path()).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().starts_with('.')));
    }

    /// Whatever has the name already, damaged or only unreadable for the moment, stays as it is.
    #[test]
    fn an_upgrade_never_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ambar.db");
        let c = v1(&path);
        let first = dir.path().join("ambar.db.before-v2");
        std::fs::write(&first, b"half a copy").unwrap();
        // The names of the next seconds are taken too.
        let now = crate::now();
        for s in now..now + 60 {
            std::fs::write(dir.path().join(format!("ambar.db.before-v2-{s}")), b"taken").unwrap();
        }
        copy_before_upgrade(&c, &path, 2).unwrap();
        assert_eq!(std::fs::read(&first).unwrap(), b"half a copy");
        let mut good = Vec::new();
        for e in std::fs::read_dir(dir.path()).unwrap() {
            let p = e.unwrap().path();
            let name = p.file_name().unwrap().to_str().unwrap().to_owned();
            if name.starts_with("ambar.db.before-v2-") && std::fs::read(&p).unwrap() != b"taken" {
                assert_eq!(version(&Connection::open(&p).unwrap()).unwrap(), 1);
                good.push(name);
            }
        }
        assert_eq!(good.len(), 1);
        // The next start finds that one.
        copy_before_upgrade(&c, &path, 2).unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().filter(|e| e.as_ref().unwrap().path().extension().is_some()).count(), 65);
    }

    /// An old server that still writes between the copy and the upgrade.
    #[test]
    fn an_upgrade_starts_only_from_what_was_copied() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ambar.db");
        let old = v1(&path);
        old.execute("INSERT INTO users (name, name_key, role, created) VALUES ('Boss', 'boss', 'member', 1)", []).unwrap();
        let mut c = connect(&path).unwrap();
        let seen = data_version(&c).unwrap();
        copy_before_upgrade(&c, &path, 2).unwrap();
        old.execute("UPDATE users SET role = 'admin'", []).unwrap();
        assert!(!migrate(&mut c, MAIN_STEPS, Some(seen)).unwrap());
        assert!(!migrate(&mut c, MAIN_STEPS, None).unwrap());
        assert_eq!(version(&c).unwrap(), 1, "nothing was changed");
        // The whole way copies again, although only a role differs.
        upgrade(&mut c, &path, MAIN_STEPS).unwrap();
        assert_eq!(version(&c).unwrap(), 2);
        let roles: HashSet<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.to_string_lossy().contains(".before-v2"))
            .map(|p| Connection::open(p).unwrap().query_row("SELECT role FROM users", [], |r| r.get(0)).unwrap())
            .collect();
        assert_eq!(roles, HashSet::from(["member".to_string(), "admin".to_string()]));
    }
}
