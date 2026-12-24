//! Types that cross a boundary: client ↔ server, and `ops` ↔ CLI / MCP / GUI / engine plugins.
//!
//! Compatibility: add fields with `#[serde(default)]`; never rename or repurpose one.

use serde::{Deserialize, Serialize};
use std::fmt;

pub const PROTOCOL_VERSION: u32 = 1;
pub const DEFAULT_PORT: u16 = 7420;

pub type Result<T, E = AmbarError> = std::result::Result<T, E>;

/// Stable, machine-readable error codes. Scripts and AI agents branch on these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    /// Bad arguments or malformed request.
    Invalid,
    NotAWorkspace,
    NotFound,
    AlreadyExists,
    /// Missing, unknown or expired session: sign in again.
    Unauthorized,
    /// Wrong user name or password (never says which).
    BadLogin,
    /// The account needs a password, and none was given.
    PasswordRequired,
    /// Known user, insufficient role.
    Forbidden,
    /// Someone else holds the lock.
    Locked,
    /// A newer revision exists; sync first.
    Outdated,
    /// Unresolved conflicts block the operation.
    Conflicts,
    /// Submit refers to chunks the server does not have yet.
    MissingChunks,
    NothingToSubmit,
    MassDelete,
    /// A file changed while it was being read.
    FileChanged,
    /// A file is open in another program.
    FileInUse,
    WorkspaceBusy,
    /// Server unreachable.
    Offline,
    /// The server's certificate is not the pinned one.
    ServerIdentity,
    RateLimited,
    DiskFull,
    Corrupt,
    IncompatibleVersion,
    /// The server's data is in use by another Ambar process, which may be an older version of it.
    AlreadyHosting,
    /// The server advertises no address another computer could use (it only listens on itself).
    NoAddress,
    Internal,
    #[serde(other)]
    Unknown,
}

impl Code {
    pub fn http_status(self) -> u16 {
        match self {
            Code::Invalid | Code::MassDelete => 400,
            Code::Unauthorized | Code::BadLogin => 401,
            Code::PasswordRequired => 400,
            Code::Forbidden => 403,
            Code::NotFound => 404,
            Code::AlreadyExists | Code::Locked | Code::Outdated | Code::Conflicts | Code::MissingChunks | Code::NoAddress => 409,
            Code::AlreadyHosting => 409,
            Code::IncompatibleVersion => 426,
            Code::RateLimited => 429,
            Code::DiskFull => 507,
            _ => 500,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AmbarError {
    pub code: Code,
    /// What happened, in one sentence.
    pub message: String,
    /// What to do about it: a command or an action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// The files concerned, with a reason each.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<PathProblem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PathProblem {
    pub path: String,
    pub code: Code,
    pub message: String,
}

impl AmbarError {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), hint: None, paths: vec![] }
    }
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
    pub fn paths(mut self, paths: Vec<PathProblem>) -> Self {
        self.paths = paths;
        self
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(Code::Invalid, message)
    }
    pub fn internal(message: impl fmt::Display) -> Self {
        Self::new(Code::Internal, message.to_string())
    }
}

impl fmt::Display for AmbarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for AmbarError {}

impl From<std::io::Error> for AmbarError {
    fn from(e: std::io::Error) -> Self {
        let code = match e.kind() {
            std::io::ErrorKind::NotFound => Code::NotFound,
            std::io::ErrorKind::StorageFull => Code::DiskFull,
            _ => Code::Internal,
        };
        Self::new(code, e.to_string())
    }
}
impl From<serde_json::Error> for AmbarError {
    fn from(e: serde_json::Error) -> Self {
        Self::invalid(e.to_string())
    }
}

/// `{ "error": … }`, the body of every failed HTTP reply.
#[derive(Debug, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: AmbarError,
}

// ───────────────────────────── protocol ─────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Viewer,
    Member,
    Admin,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerInfo {
    pub server_id: String,
    pub name: String,
    pub version: String,
    pub protocol: u32,
}

/// Payload of `ambar://join/<base64url>`. Short names keep the link short.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InviteLink {
    /// Hosts or IPs, best first. IPv6 without brackets.
    #[serde(rename = "a")]
    pub addresses: Vec<String>,
    #[serde(rename = "p")]
    pub port: u16,
    /// SHA-256 of the server certificate (DER), base64url without padding.
    #[serde(rename = "f")]
    pub fingerprint: String,
    /// Empty in a server link.
    #[serde(rename = "c", default, skip_serializing_if = "String::is_empty")]
    pub code: String,
    /// Suggested user name.
    #[serde(rename = "n", default, skip_serializing_if = "String::is_empty")]
    pub name: String,
}

pub const INVITE_PREFIX: &str = "ambar://join/";
/// An address with its fingerprint: everything a new computer needs besides a name and a password.
pub const SERVER_PREFIX: &str = "ambar://server/";

impl InviteLink {
    pub fn encode(&self) -> String {
        use base64::Engine;
        let json = serde_json::to_vec(self).expect("invite serialises");
        let prefix = if self.code.is_empty() { SERVER_PREFIX } else { INVITE_PREFIX };
        format!("{prefix}{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json))
    }
    /// Tolerates what chat programs do to links: surrounding whitespace, quotes, `<…>`, trailing `/`.
    pub fn decode(link: &str) -> Result<Self> {
        use base64::Engine;
        let bad = || AmbarError::invalid("This is not a valid Ambar invite.").hint("Copy the whole link; it starts with ambar://join/");
        let s: String = link.chars().filter(|c| !c.is_whitespace()).collect();
        let s = s.trim_matches(|c| matches!(c, '<' | '>' | '"' | '\'' | '`'));
        let s = s.strip_prefix(INVITE_PREFIX).or_else(|| s.strip_prefix(SERVER_PREFIX)).ok_or_else(bad)?.trim_end_matches('/');
        let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s).map_err(|_| bad())?;
        serde_json::from_slice(&raw).map_err(|_| bad())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JoinRequest {
    pub code: String,
    /// Overrides the invited name if given.
    #[serde(default)]
    pub name: Option<String>,
    /// The new account's password, or the existing account's current one (DESIGN §12).
    #[serde(default)]
    pub password: Option<Secret>,
    #[serde(default = "yes")]
    pub remember: bool,
    /// Computer name, shown to the admin.
    pub device: String,
    pub protocol: u32,
}

fn yes() -> bool {
    true
}

/// A password in transit. `Debug` never shows it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(…)")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginRequest {
    pub user: String,
    pub password: Secret,
    #[serde(default = "yes")]
    pub remember: bool,
    pub device: String,
    pub protocol: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasswordRequest {
    /// Required unless the account has no password yet.
    #[serde(default)]
    pub current: Option<Secret>,
    pub new: Secret,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoleRequest {
    pub role: Role,
}

/// One signed-in computer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    /// Public id, not the token.
    pub id: String,
    pub user: String,
    pub device: String,
    pub created: i64,
    pub last_seen: i64,
    pub expires: i64,
    /// The session that asked.
    pub current: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JoinReply {
    pub token: String,
    pub user: UserInfo,
    pub server: ServerInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserInfo {
    pub name: String,
    pub role: Role,
    pub created: i64,
    #[serde(default)]
    pub last_seen: Option<i64>,
    #[serde(default)]
    pub disabled: bool,
    /// Servers from before accounts had passwords do not send it.
    #[serde(default = "yes")]
    pub password_set: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InviteRequest {
    pub name: String,
    pub role: Role,
    #[serde(default)]
    pub days: Option<u32>,
    /// For an existing account: whoever uses the invite chooses a new password.
    #[serde(default)]
    pub reset: bool,
}

/// The server returns the code; the caller composes the link from its own list of addresses when it
/// runs on the host, otherwise the server's `link` is used as is.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InviteReply {
    pub code: String,
    pub link: String,
    pub addresses: Vec<String>,
    pub expires: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    Unreal,
    Unity,
    Godot,
    #[default]
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectInfo {
    pub id: i64,
    pub name: String,
    pub engine: Engine,
    /// gitignore-style patterns of files that need a lock, matched case-insensitively.
    pub lock_patterns: Vec<String>,
    pub head: u64,
    pub created: i64,
    #[serde(default)]
    pub files: u64,
    /// Logical size of the latest revisions.
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateProject {
    pub name: String,
    pub engine: Engine,
    pub lock_patterns: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateProject {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub engine: Option<Engine>,
    #[serde(default)]
    pub lock_patterns: Option<Vec<String>>,
}

/// `lock_version` changes whenever a lock is taken or released.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Poll {
    pub head: u64,
    pub lock_version: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileHead {
    pub path: String,
    /// Change that last touched the file. 0: the file has never existed.
    pub rev: u64,
    pub deleted: bool,
    pub file_id: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tree {
    /// The change this tree describes.
    pub at: u64,
    pub files: Vec<FileHead>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileQuery {
    pub paths: Vec<String>,
    /// As of this change; default: latest.
    #[serde(default)]
    pub at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkRef {
    /// Hex BLAKE3 of the raw bytes.
    pub id: String,
    pub len: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub file_id: String,
    pub size: u64,
    pub chunks: Vec<ChunkRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileOp {
    Add,
    Edit,
    Delete,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubmitFile {
    pub path: String,
    pub op: FileOp,
    /// The revision this edit is based on. 0 when the file does not exist (or was deleted).
    pub base_rev: u64,
    /// Absent for deletes.
    #[serde(default)]
    pub manifest: Option<Manifest>,
    /// This file continues the history of that one (which the same change deletes).
    #[serde(default)]
    pub moved_from: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubmitRequest {
    pub workspace: String,
    pub message: String,
    pub files: Vec<SubmitFile>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub keep_locks: bool,
    /// Random id making a retried submit idempotent: the server answers with the original change.
    pub nonce: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubmitReply {
    pub change: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangeInfo {
    pub change: u64,
    pub user: String,
    #[serde(default)]
    pub agent: Option<String>,
    pub message: String,
    pub time: i64,
    pub files: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: String,
    pub op: FileOp,
    pub file_id: String,
    pub size: u64,
    /// Revision before this change, 0 if none.
    pub prev_rev: u64,
    #[serde(default)]
    pub prev_file_id: String,
    #[serde(default)]
    pub moved_from: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangeDetail {
    #[serde(flatten)]
    pub info: ChangeInfo,
    pub changed: Vec<ChangedFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockInfo {
    pub path: String,
    pub user: String,
    pub workspace: String,
    /// Name of the computer the workspace is on.
    #[serde(default)]
    pub device: String,
    #[serde(default)]
    pub agent: Option<String>,
    pub since: i64,
}

/// Locking a path that does not exist yet is allowed: it reserves the name.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockRequest {
    pub workspace: String,
    #[serde(default)]
    pub device: String,
    #[serde(default)]
    pub agent: Option<String>,
    pub files: Vec<LockFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockFile {
    pub path: String,
    /// Refused as `outdated` unless this is the current revision (0: does not exist).
    pub base_rev: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnlockRequest {
    pub workspace: String,
    pub paths: Vec<String>,
    /// Admins only: release locks held by others.
    #[serde(default)]
    pub force: bool,
}

/// Taking a lock you already hold, or releasing one nobody holds, counts as granted.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LockReply {
    pub granted: Vec<String>,
    pub denied: Vec<PathProblem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShelveRequest {
    pub message: String,
    #[serde(default)]
    pub agent: Option<String>,
    pub files: Vec<SubmitFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShelfInfo {
    pub id: i64,
    pub user: String,
    #[serde(default)]
    pub agent: Option<String>,
    pub message: String,
    pub time: i64,
    pub files: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShelfDetail {
    #[serde(flatten)]
    pub info: ShelfInfo,
    pub changed: Vec<SubmitFile>,
}

// ───────────────────────────── op results ─────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerEntry {
    pub server_id: String,
    pub name: String,
    pub user: String,
    pub role: Role,
    pub addresses: Vec<String>,
    pub port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceInfo {
    pub root: String,
    pub workspace: String,
    pub project: ProjectInfo,
    pub server: String,
    pub user: String,
    #[serde(default)]
    pub server_id: String,
    /// The user's role on that server, as of joining.
    #[serde(default = "default_role")]
    pub role: Role,
}

fn default_role() -> Role {
    Role::Member
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileState {
    Unchanged,
    Added,
    Modified,
    Deleted,
    Moved,
    Conflict,
    /// Not tracked and matched by an ignore rule.
    Ignored,
    /// Neither on disk nor tracked.
    Missing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Warning {
    /// Lockable file changed without a checkout, and nobody holds the lock.
    NotCheckedOut,
    /// Changed here while someone else holds the lock: this cannot be submitted.
    LockedByOther,
    /// A newer revision exists on the server.
    Outdated,
    /// Unity: the asset or its .meta is missing from the changes.
    MetaMismatch,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockView {
    pub user: String,
    /// Held by this workspace.
    pub mine: bool,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub device: String,
    pub since: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileInfo {
    pub path: String,
    pub state: FileState,
    pub tracked: bool,
    pub lockable: bool,
    pub writable: bool,
    /// 0 when not synced here.
    pub have_rev: u64,
    /// 0 when unknown (offline) or not on the server.
    pub head_rev: u64,
    #[serde(default)]
    pub head_deleted: bool,
    pub size: u64,
    #[serde(default)]
    pub lock: Option<LockView>,
    #[serde(default)]
    pub moved_from: Option<String>,
    #[serde(default)]
    pub warnings: Vec<Warning>,
    /// Text that a three-way merge can handle (not lockable, UTF-8, at most 4 MiB). Read from disk
    /// for conflicts; elsewhere it only says whether the file is lockable.
    #[serde(default)]
    pub mergeable: bool,
}

/// A page of the tracked files (`files` op).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FileList {
    /// Matching files in all pages.
    pub total: u64,
    pub files: Vec<FileInfo>,
}

/// A folder inside a [`FolderView`], with everything below it counted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderInfo {
    pub name: String,
    /// Files on disk (ignored ones are not counted).
    pub files: u64,
    /// Their size in bytes.
    pub size: u64,
    /// Changed here.
    pub changed: u64,
    /// Checked out, by anyone; offline only those checked out here.
    pub locked: u64,
    /// Newer on the server; 0 when offline.
    pub incoming: u64,
}

/// One level of the workspace (`browse` op).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FolderView {
    /// Empty for the workspace root.
    pub path: String,
    pub folders: Vec<FolderInfo>,
    /// Also files that are only on the server so far (state `missing`, with a `head_rev`).
    pub files: Vec<FileInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IncomingFile {
    pub path: String,
    pub deleted: bool,
    pub rev: u64,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusReport {
    pub workspace: WorkspaceInfo,
    pub online: bool,
    pub synced_to: u64,
    /// Equal to `synced_to` when offline.
    pub head: u64,
    /// Files that differ from the synced state, conflicts included.
    pub changes: Vec<FileInfo>,
    /// Locked by this workspace and not modified.
    pub checked_out: Vec<FileInfo>,
    /// Locks of other people and other workspaces.
    pub others: Vec<LockInfo>,
    /// Newer on the server; at most 1000, see `incoming_total`.
    pub incoming: Vec<IncomingFile>,
    pub incoming_total: u64,
    pub conflicts: u64,
    /// Things worth knowing that belong to no single file.
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EditReport {
    pub done: Vec<String>,
    pub denied: Vec<PathProblem>,
    /// Updated to the latest revision before locking.
    #[serde(default)]
    pub synced: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncReport {
    pub synced_to: u64,
    pub updated: u64,
    pub deleted: u64,
    pub merged: Vec<String>,
    pub conflicts: Vec<String>,
    /// Left alone, typically because another program has the file open.
    pub skipped: Vec<PathProblem>,
    pub downloaded_bytes: u64,
    /// Bytes that did not need downloading because they were already here.
    pub reused_bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SubmitReport {
    pub change: u64,
    pub files: u64,
    pub uploaded_bytes: u64,
    pub total_bytes: u64,
    /// Things worth knowing, e.g. Unity assets submitted without their `.meta`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Also the result of resolve, restore, rollback and unshelve: files whose content was replaced.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RevertReport {
    pub done: Vec<String>,
    pub skipped: Vec<PathProblem>,
    /// Trash entry holding what was replaced.
    #[serde(default)]
    pub trash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffFile {
    pub path: String,
    pub state: FileState,
    pub binary: bool,
    pub old_size: u64,
    pub new_size: u64,
    /// Unified diff; empty for binaries and files over 4 MiB.
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffReport {
    pub files: Vec<DiffFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrashEntry {
    pub id: String,
    pub op: String,
    pub time: i64,
    pub files: Vec<String>,
    pub size: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MaintenanceReport {
    pub chunks: u64,
    pub bytes: u64,
    #[serde(default)]
    pub copied: u64,
    #[serde(default)]
    pub removed: u64,
    #[serde(default)]
    pub problems: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckLevel {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub level: CheckLevel,
    pub title: String,
    pub detail: String,
    #[serde(default)]
    pub fix: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorReport {
    pub checks: Vec<DoctorCheck>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invite_round_trip_and_chat_damage() {
        let link = InviteLink {
            addresses: vec!["pc.tail1.ts.net".into(), "100.64.0.1".into()],
            port: 7420,
            fingerprint: "abc".into(),
            code: "xyz".into(),
            name: "Ayşe".into(),
        };
        let s = link.encode();
        let back = InviteLink::decode(&format!("  <{}\n{}> ", &s[..30], &s[30..])).unwrap();
        assert_eq!(back.name, "Ayşe");
        assert_eq!(back.addresses, link.addresses);
        assert!(InviteLink::decode("https://example.com").is_err());
        assert!(InviteLink::decode("ambar://join/!!!").is_err());
    }

    #[test]
    fn unknown_error_code_is_tolerated() {
        let e: AmbarError = serde_json::from_str(r#"{"code":"from_the_future","message":"x"}"#).unwrap();
        assert_eq!(e.code, Code::Unknown);
    }
}
