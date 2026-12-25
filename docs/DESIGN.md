# Ambar design

*Ambar* is Turkish for "depot". It is version control for small game teams (2–20 people): one
executable, one person's PC as the server, enforced locks on binary assets, and a first-class
interface for AI agents.

This file is the contract between the parts of the codebase. If code and this file disagree, fix one
of them in the same change.

## 1. Principles

1. **One binary.** `ambar` is the server, the client, the GUI and the MCP server. No database to
   install, no certificates to trust, no typemap to write.
2. **Binary files are locked, text files are free.** A *lockable* file (`.uasset`, `.fbx`, `.psd`…) is
   read-only on disk until you check it out, and the server refuses a submit that would step on
   someone else's lock. Everything else is always writable and merged on sync.
3. **Work is never destroyed silently.** Whenever Ambar overwrites or deletes content that is not on
   the server, it first moves the old bytes to `.ambar/trash/`. This is what makes it safe to hand to
   an AI agent.
4. **An acknowledged submit is durable.** The server fsyncs every chunk and the database before it
   answers.
5. **Secure by default.** Always TLS, with the server's key pinned through the invite. The server
   listens on loopback + Tailscale unless told otherwise.
6. **One operation layer.** The CLI, the MCP server and the GUI all call `ops::dispatch(name, args)`.
   A feature that exists in one exists in all three, with the same JSON.

## 2. Concepts

- **Server**: a data directory plus a listening process. Has users and projects.
- **Project**: a tree of files with one linear history (no branches in v0.1; shelves cover
  work-in-progress).
- **Change**: a numbered atomic submit, `1, 2, 3…` per project. A file's *revision* is the number of the
  change that last touched it.
- **Workspace**: a folder with `.ambar/` inside, attached to one project. Has a random id.
- **Lock**: (project, path) → (user, workspace). Exclusive. Released on submit, revert or `unlock`.
- **Shelf**: changes parked on the server without becoming history.

## 3. Source layout

```
crates/core/       model.rs (all shared types) paths.rs rules.rs chunk.rs
crates/server/     store.rs db.rs api.rs password.rs throttle.rs tls.rs maintenance.rs
crates/client/     config.rs protect.rs remote.rs state.rs scan.rs transfer.rs sync.rs submit.rs merge.rs trash.rs
crates/ambar/      main.rs ops.rs cli.rs mcp.rs gui.rs + gui/ (plain JS modules, one per page, embedded)
                   window.rs instance.rs setup.rs win.rs thumb.rs (the app)
                   host.rs daily.rs discord.rs (what a host does) update.rs web.rs (HTTPS to GitHub and Discord)
                   net.rs (Tailscale, addresses) doctor.rs service.rs plugins.rs
plugins/           unreal/ unity/ godot/   (embedded into the binary)
```

## 4. Paths

Project paths are relative, `/`-separated, NFC. `paths::normalize` rejects: empty, absolute, drive
letters, `.`/`..` segments, `\`, control characters, `<>:"|?*`, segments ending in space or dot,
Windows device names (`CON`, `nul.txt`…), segments > 255 bytes, a first segment equal to `.ambar`
(any case). Both sides validate: the server because clients are untrusted, the client because a
server must not be able to write outside the workspace.

`path_key` is the lowercase form. Two paths with the same key are the same file: the server refuses a
submit that would create `Foo.uasset` beside `foo.uasset`. A case-only rename is one `edit`-type
change whose `path` differs in case. Symlinks/junctions are never followed or stored (reported as a warning).
Before writing, the client checks that no existing parent of the target is a symlink/junction.

## 5. Content

FastCDC v2020, min 256 KiB, average 1 MiB, max 4 MiB. Chunk id = BLAKE3 of the raw bytes. Chunks are
zstd level 3 on wire and disk; already compressed data is stored with zstd too (cheap, uniform).

`file_id = BLAKE3("ambar-file-v1" ‖ for each chunk: id[32] ‖ len as u32 LE)`. The server can therefore
verify a file from its chunk list alone. An empty file has zero chunks.

Changing the parameters changes ids: they are frozen by a golden test.

**Frame format** for chunk transfer, repeated: `id[32] ‖ stored_len u32 LE ‖ stored bytes (zstd)`.
A receiver must cap decompression at 4 MiB and verify the id.

## 6. Server

Data directory: `ambar.db` (SQLite, WAL, `synchronous=FULL`), `small.db` (SQLite, WAL,
`synchronous=FULL`, 16 KiB pages: `blobs(id, data)`, the stored bytes of every chunk whose stored form
is ≤ 128 KiB), `objects/ab/<hex>` (one zstd file per larger chunk), `tls/` (key + self-signed cert,
generated once), `server.json` (name, port, id), `tmp/`, `lock` (prevents two processes using one
directory), `maintenance.lock` (held shared by backups and exclusively by gc, so gc of a stopped server
never deletes what a backup is copying). The `chunks` row records which store holds a chunk (`small`), so the threshold may change
without losing track of existing chunks. One file per small asset would cost one fsync each; a batch
of small chunks costs one transaction.

Durability rule: a chunk is *trusted* only when its row exists in the `chunks` table, and the row is
written only after its bytes are durable: committed to `small.db`, or for a file fsynced and renamed
into place. An upload batch writes `small.db` in one transaction and its files in parallel passes
(write all, fsync all, rename all), then commits all its rows in one `ambar.db` transaction. A submit
is acknowledged only after all its chunks are trusted. Stray blobs and files after a crash are ignored,
overwritten by the next upload of the same chunk, and removed by gc. An upload is refused if a chunk's
stored form is larger than its content allows (`raw + raw/128 + 1 KiB`: zstd never needs more, so
anything above is padding), and a `chunks/get` reply holds at most 65 MiB of frames as well as 64 MiB
of content.

Every read request runs in one read transaction, so all its queries see one snapshot while writes
commit beside it (`tree` never mixes two changes, `shelf` never sees half a deletion).

Submit is one `BEGIN IMMEDIATE` transaction which checks, for every file, in order: valid path; no
other user/workspace holds the lock (`locked`); `base_rev` equals the current revision, or 0 if the file
does not exist (`outdated`); every chunk trusted (`missing_chunks`, the client uploads and retries)
with the length the manifest claims (`invalid`); at most 1,000,000 chunks per file (≈ 1 TiB), the
most one `manifests` reply holds. Shelve checks content the same way.
All problems are collected and returned together, then nothing is written. On success the caller's
locks on those paths are released (unless `keep_locks`).

Nobody is ever forced to lock before a submit: if a lockable file is unlocked and `base_rev` is current,
submit is safe. The lock's job is to stop the *other* person in advance.

Roles: `admin` (everything), `member` (read/write), `viewer` (read). Tokens are 32 random bytes; only
their BLAKE3 hash is stored. Invite codes: 16 random bytes, hashed, single use, 7 days by default.
An invite made out to the name of an active account adds a computer to it and must carry that
account's role (`already_exists` otherwise, at invite and again at join). Revoking deletes the
account's tokens, locks and open invites; only an invite made afterwards re-enables it, with the role
that invite names. Join and login are rate limited (section 12). `/v1/info`, `/v1/join` and `/v1/login`
are the only endpoints without a token. Every write re-checks the token and role inside its transaction,
so a request whose body was still arriving when its user was revoked changes nothing.

Limits against slow or greedy clients: a request body must arrive within 60 s, or deliver 960 KiB
(32 KiB/s) in that time and in every 30 s after; early bytes buy no time to crawl later. Bodies and
replies that may be large (`chunks`, `chunks/get`, `submit`, shelve, `manifests`, lists over 1 MiB)
take a memory slot (16 lists, 8 chunk transfers, 2 submits), at most half of them per user, held until
the reply has been handed to the connection. Only bodies under a slot reserve memory for their
announced length; `join` and `login` bodies are at most 16 KiB. Connections: 1024 open at once, 256 per address
(an IPv6 /64 counts as one address), so a team behind one NAT is not cut off.

Backup (`maintenance::backup`, and `backup_again` for the daily one) copies what the target lacks, then installs keys, `server.json` and
the database last. Anything that could not be copied (a full or failing backup disk, an unreadable
source file) ends it with an error, leaving the previous backup as it was. A chunk damaged on the
server is fine when the target already holds a good copy; without one it is lost either way, so the
backup goes ahead without it and lists it in `problems` instead of blocking every later backup.
A folder with the data of another server, or with a database and nothing that says whose it is, is
refused before anything is written there.

### What a host does by itself

Both live in `<data>/host.json` (section 10), are set on the host PC only and work the same in `ambar host` and in the
app. Neither ever delays or refuses a request of the team, or the end of the program.

**Daily backup** (`daily_backup: {to, last, tried, error}`). Op `backup {to, daily: true}` makes a backup now and, once
that has succeeded, one every day; `{daily: false}` ends that. It is due 20 hours after `last` (so a PC that is switched
on every evening makes one every evening), at the earliest a minute after the host started. When one fails or is
interrupted, it is tried again an hour after it began (`tried`), and `error` says why it failed until one succeeds. It
only ever writes to a folder that already holds a backup of *this* server (`server.json` with the same id): when the
backup disk is not plugged in, or another one has its drive letter, nothing is created there. A backup made by hand to
the same folder counts. One that had to leave out damaged chunks (`problems`) counts too, but `error` says so
(`corrupt`). Closing the program in the middle leaves the previous backup complete, as always.

**Discord** (`discord: {webhook, lang, error}`). Op `discord {webhook, lang}` posts a greeting to the webhook and
stores it only if Discord took it. From then on every submit is announced: who, project, message, number of files, the
first few names, in the language `lang` (`en`, `tr`).
- The webhook is a secret: whoever has it can post to the channel. It is never in arguments, logs, error messages or
  replies (also not in those of `/api/hosting`), and only `https://discord.com/api/webhooks/ID/TOKEN` (also
  `discordapp.com`, `ptb.` and `canary.`) is accepted, so a host cannot be made to call any other address.
- The host reads what to announce from the database: it remembers the last change it announced per project, starting
  with the ones there are when it starts. A repeated submit is therefore announced once, and in order. It reads again
  only when Discord is through with the messages before; more than 5 new changes of a project by then become one
  message. What is submitted while Discord is not connected is never announced later, nor is what was still waiting
  when the host stopped.
- User text is escaped, shortened to Discord's limits and can mention nobody (`allowed_mentions: {parse: []}`).
- Discord away or slow: three tries, then the message is dropped and `error` says why until one gets through. `429`
  waits as long as Discord asks for (at most a minute). A webhook that no longer exists (401, 403, 404: `error` is
  `not_found`) is not tried again until it is set anew or a test message gets through.
- Builds with debug assertions also accept `http://127.0.0.1:PORT/api/webhooks/…`, for tests; released ones do not.

### HTTP API (TLS, `Authorization: Bearer <token>`, bodies are the types in `model.rs`)

| Method and path | Body → reply |
|---|---|
| `GET /v1/info` | → `ServerInfo` |
| `POST /v1/join` | `JoinRequest` → `JoinReply` |
| `GET /v1/me` | → `UserInfo` |
| `GET /v1/projects` · `POST /v1/projects` | → `[ProjectInfo]` · `CreateProject` → `ProjectInfo` |
| `PATCH /v1/projects/{p}` (admin) | `UpdateProject` → `ProjectInfo` |
| `GET /v1/projects/{p}/poll` | → `Poll` (head, lock_version; cheap) |
| `GET /v1/projects/{p}/tree?since=N&at=M` | → `Tree`: files whose latest revision ≤ M is > N, deletions included when N>0 |
| `POST /v1/projects/{p}/files` | `FileQuery` → `[FileHead]` for exact paths |
| `POST /v1/projects/{p}/manifests` | `[file_id]` → `[Manifest]` |
| `POST /v1/projects/{p}/chunks/missing` | `[chunk_id]` → `[chunk_id]` |
| `POST /v1/projects/{p}/chunks` | frames (≤ 64 MiB) → `{}` |
| `POST /v1/projects/{p}/chunks/get` | `[chunk_id]` (≤ 64 MiB raw) → frames |
| `POST /v1/projects/{p}/submit` | `SubmitRequest` → `SubmitReply` |
| `GET /v1/projects/{p}/history?path=&before=&limit=` | → `[ChangeInfo]` |
| `GET /v1/projects/{p}/changes/{n}` | → `ChangeDetail` |
| `GET /v1/projects/{p}/locks` | → `[LockInfo]` |
| `POST /v1/projects/{p}/lock` · `/unlock` | `LockRequest` → `LockReply` · `UnlockRequest` → `LockReply` |
| `GET/POST /v1/projects/{p}/shelves`, `GET/DELETE …/shelves/{id}` | `ShelveRequest` → `ShelfInfo`, `ShelfDetail` |
| `GET /v1/users` · `POST /v1/invites` (admin) · `POST /v1/users/{name}/revoke` (admin) | `UserInfo` · `InviteRequest` → `InviteReply` |

`{p}` is the project's numeric id. Errors are `{ "error": AmbarError }` with a matching HTTP status.
Locking is all-or-nothing per path, not per request: `LockReply` lists `granted` and `denied`.

### Invite link

`ambar://join/<base64url(JSON InviteLink)>` with the addresses to try, port, SHA-256 fingerprint of the
certificate, and the code. The client trusts exactly that certificate and nothing else, so an invite
that travelled over a safe channel makes a plain port-forward safe against interception too.

## 7. Client

Home: `~/.ambar/` or `$AMBAR_HOME`. `config.json` holds servers (addresses, fingerprint, token, user
name), and known workspaces for the GUI. Never put tokens in the workspace. On Unix `0600` in a
`0700` folder from the moment it is written.

Workspace: `.ambar/workspace.json` (id, server id, project id/name), `.ambar/state.db`, `.ambar/trash/`,
`.ambar/tmp/`, `.ambar/lock` (one mutating operation at a time; wait up to 30 s, then `workspace_busy`).

`state.db`: `files(path_key PK, path, rev, file_id, size, mtime_ns, lockable)`, `conflicts(path_key,
path, base_rev, base_id, theirs_rev, theirs_id)`, `meta(synced_to, …)`.

**Scan.** Walk honouring `.ambarignore` (gitignore syntax, at any level) and built-in ignores
(`.ambar/`, `.git/`). Same size and mtime as recorded → unchanged. Otherwise hash. A recorded mtime
within 2 s of when it was recorded is not trusted (racily clean). If the hash matches, refresh the
mtime. Untracked files that are not ignored are *added* automatically: there is no `add` command. A
tracked file that later matches an ignore rule stays tracked.

**Moves.** A deleted and an added file with the same non-empty `file_id` are reported as `moved`.

**checkout (`edit`).** If the file is unmodified and behind, sync it first; then lock on the server;
then clear the read-only bit. If modified locally and behind: `outdated`. Offline with `offline: true`:
only make it writable.

**sync.** Get the tree delta, download with local chunk reuse (the old local version is a chunk
source), write to `.ambar/tmp`, then rename into place and record state per file. Interruptible: a
re-run continues. Locally modified and changed upstream: text → three-way merge (clean result keeps the
file modified on the new base; overlap → conflict markers + conflict row); binary → keep mine on disk,
conflict row. Upstream deleted + modified locally → conflict row. A new upstream file over an untracked
local file with different content → same treatment with an empty base. A file in use by the editor →
report it in `skipped`, leave its state unchanged so the next sync retries it.
`synced_to` advances only when nothing was skipped. Invariant: `synced_to = S` means every path in the
workspace is at its revision as of S or newer, unless the difference is a local change or a recorded
conflict. A partial sync to a target older than S lowers S to that target (the next sync then compares
from there and brings those paths forward). `edit` locks with the revision recorded for the file on disk,
so the server refuses a lock on a stale copy.

**resolve.** `mine`: keep my bytes, rebase onto theirs. `theirs`: mine to trash, take theirs.
`merged`: I edited the file; refuse if conflict markers remain.

**submit.** Scan (or the given paths), refuse on conflicts, upload missing chunks (resumable by nature:
chunks already there are skipped), submit, update state, make lockable files read-only again. If a file changed while it was being
read, retry it, then fail with `file_changed`. Deleting more than 50 files *and* more than 20 % of the
project needs `confirm_mass_delete`.

**revert.** Local bytes to trash, restore the synced revision, release the lock.

**rollback(change).** Writes the state of the project (or paths) as of `change` into the workspace as
ordinary local changes; the user reviews and submits. History is never rewritten.

**shelve** leaves the workspace as it is, locks included; **unshelve** puts replaced local bytes in the trash and checks out
lockable files, skipping those locked by others.

**trash.** `.ambar/trash/<timestamp>-<op>/<path>` + `manifest.json`. Kept 30 days or 10 GiB, oldest
first; never prune the newest entry.

## 8. Operations (`ops::dispatch`)

Envelope everywhere: `{"ok":true,"data":…}` or `{"ok":false,"error":{"code","message","hint","paths"}}`.
CLI exit codes: 0 ok, 1 error, 2 usage, 3 done but needs attention (conflicts, skipped or denied files).
Every op takes paths relative to the workspace root, or absolute paths inside it; directories are
expanded; globs are allowed. All result types are in `model.rs`.

| op (CLI name) | args | data |
|---|---|---|
| `status` | `paths?, offline?` | `StatusReport` |
| `file_info` (`info`) | `paths` | `[FileInfo]`, one per given path, no directory expansion, no full scan |
| `files` | `filter?, limit?, offset?` | `FileList` `{total, files:[FileInfo]}`: tracked files whose path contains `filter` (case-insensitive; glob if it has `*`), sorted; offline works |
| `edit` | `paths, offline?` | `EditReport` |
| `unlock` | `paths, force?` | `EditReport` (`force`: admin, someone else's lock) |
| `sync` | `paths?, to?` | `SyncReport` |
| `submit` | `message, paths?, keep_locks?, confirm_mass_delete?` | `SubmitReport` |
| `revert` | `paths` | `RevertReport` |
| `resolve` | `paths, using: mine\|theirs\|merged` | `RevertReport` |
| `diff` | `paths?, change?` | `DiffReport` (unified text; binaries summarised) |
| `history` | `path?, limit?, before?` | `[ChangeInfo]` |
| `show` | `change` | `ChangeDetail` |
| `export` | `path, change, out` | `{path, out, size}` |
| `rollback` | `change, paths?` | `RevertReport` |
| `locks` | | `[LockInfo]` |
| `shelve` / `shelves` / `unshelve` / `shelf_delete` | `message, paths?` / – / `id` / `id` | `ShelfInfo` / `[ShelfInfo]` / `RevertReport` / `{}` |
| `trash` / `restore` | – / `id, paths?` | `[TrashEntry]` / `RevertReport` |
| `rules` | `add?, remove?` or `engine` | `ProjectInfo` |
| `projects` | `server?` | `[ProjectInfo]` |
| `create` | `dir, name?, engine?, server?` | `WorkspaceInfo` (attach a folder as a new project; no submit) |
| `clone` | `project, dir, server?` | `SyncReport` |
| `join` | `link, name?` | `ServerEntry` |
| `host` | long running; see `server::serve` | – |
| `invite` / `users` / `revoke` | `name, role?, days?` / – / `name` | `InviteReply` / `[UserInfo]` / `{}` |
| `backup` | `to?, daily?, data?` | `MaintenanceReport`. `daily: true`: from now on every day; `daily: false`: no more, and without `to` no backup now either. With `daily` also `daily`: null or `{to, last, error, same_disk}` |
| `verify` / `gc` | `data?` / `data?` | `MaintenanceReport` |
| `discord` | `webhook?, lang?, off?, test?, data?` | `{on, lang, error}`. No arguments: only that. `webhook` connects (`lang`: `en`, `tr`), `lang` alone changes the language, `test` posts a test message, `off` disconnects |
| `doctor` | | `DoctorReport` |
| `ai_setup` (`ai setup`) | `dir?` | `{written: [path]}` |
| `plugin_install` (`plugin install`) | `engine?` | `{written: [path], next: string}` |

`--paths-from <file|->` reads newline-separated paths (Windows command lines are limited to 32 KB).
`ambar backup --to DIR [--daily]`, `ambar backup --stop-daily`; `ambar discord`, `ambar discord connect [--lang en|tr]
[--webhook-stdin]`, `ambar discord test`, `ambar discord off`. The webhook is asked for without echo, like a password.
`--agent NAME` / `$AMBAR_AGENT` labels locks and changes as made by an AI agent; the MCP server sets it from
the client's `clientInfo.name`.

## 9. Engine defaults

Detected from `*.uproject`, `ProjectSettings/ProjectVersion.txt`, `project.godot`. `create` writes
`.ambarignore` only if it does not exist, and sets the project's lock patterns on the server (the single source
of truth; clients cache it).

- **Unreal** ignore `Binaries/ Build/ (except Build/**/*.ico etc.) DerivedDataCache/ Intermediate/ Saved/ .vs/ *.sln *.slnx
  .idea/`; lock `*.uasset *.umap` + common binaries.
- **Unity** ignore `Library/ Temp/ Obj/ Logs/ UserSettings/ Build(s)/ MemoryCaptures/ *.csproj *.sln *.slnx`; lock
  `*.unity *.prefab` + common binaries. Warn when an asset and its `.meta` are not submitted together.
- **Godot** ignore `.godot/ .import/ *.translation`; lock `*.scn *.res` + common binaries. `.tscn/.tres` merge as text.
- **Common binaries**: models, textures, audio, video, fonts, archives, `.blend .psd .kra .spp` …

## 10. Networking

`ambar host` picks what to listen on:

| Mode | Listens on | When |
|---|---|---|
| default | loopback + the Tailscale address, if Tailscale is up | recommended |
| `--lan` | + private LAN addresses | same house/office |
| `--public` | all interfaces | port forwarding; prints a warning |

Invites list the addresses in that order: Tailscale DNS name, Tailscale IP, LAN, `--address` extras.

## 11. Crate interfaces

`ambar-server` (async inside, these signatures outside):

```rust
pub struct Server;                       // owns the data directory; Send + Sync
impl Server {
    pub fn is_initialised(data: &Path) -> bool;
    /// Creates the data directory, keys and database. Fails if already initialised.
    pub fn init(data: &Path, name: &str) -> Result<()>;
    /// The same with its first account (section 12). `ambar host` always makes one.
    pub fn init_with_admin(data: &Path, name: &str, admin: &str, password: &Secret) -> Result<()>;
    pub fn open(data: &Path) -> Result<Arc<Server>>;      // takes the process lock
    pub fn info(&self) -> ServerInfo;
    pub fn fingerprint(&self) -> String;                  // as in InviteLink
    /// What invites advertise. Set before serving; may be updated while running.
    pub fn set_advertised(&self, addresses: Vec<String>, port: u16);
    pub fn create_invite(&self, req: InviteRequest) -> Result<InviteReply>;
    pub fn users(&self) -> Result<Vec<UserInfo>>;
    pub fn projects(&self) -> Result<Vec<ProjectInfo>>;
    /// Resolves once something may have been submitted since the last time; for one listener.
    pub async fn submitted(&self);
    pub fn changes_after(&self, project: i64, after: u64, most: u64) -> Result<Vec<ChangeInfo>>;
    pub fn change_paths(&self, project: i64, change: u64, most: u64) -> Result<Vec<String>>;
    /// A session for the computer that runs the server, without a password: it has the data directory.
    pub fn owner_session(&self, user: &str, device: &str) -> Result<(String, UserInfo)>;
    pub async fn serve(self: Arc<Self>, listen: Vec<SocketAddr>, shutdown: impl Future<Output = ()> + Send + 'static) -> Result<()>;
}
/// Beside a running server, too.
pub fn reset_password(data: &Path, name: &str, password: &Secret) -> Result<()>;
pub mod maintenance {                    // all return Result<MaintenanceReport>
    pub fn backup(data: &Path, to: &Path) -> …;   // incremental; safe while the server runs
    pub fn verify(data: &Path) -> …;              // re-hashes every chunk, checks every manifest
    pub fn gc(data: &Path) -> …;                  // refuses while the server runs
}
```

`ambar-client` is synchronous:

```rust
pub fn home() -> PathBuf;                                 // $AMBAR_HOME or ~/.ambar
/// `Home::default()` is that folder. It also has login, logout, account, server_link and adopt (section 12).
impl Home { pub fn join(&self, link: &str, name: Option<&str>, password: Option<&Secret>, remember: bool) -> Result<ServerEntry>; }
pub fn servers() -> Result<Vec<ServerEntry>>;
pub fn known_workspaces() -> Result<Vec<KnownWorkspace>>; // { root, project, server_id }, GUI start page
/// `server`: id or name; None = the only one, or an error listing them.
pub fn admin(server: Option<&str>) -> Result<Remote>;     // projects(), users(), invite(), revoke()…
pub trait Progress: Send + Sync { fn update(&self, stage: &str, done: u64, total: u64); }
pub struct Ctx { pub agent: Option<String>, pub progress: Arc<dyn Progress> }
pub struct Workspace;
impl Workspace {
    pub fn open(from: &Path, ctx: Ctx) -> Result<Self>;   // searches upwards for .ambar/
    pub fn create(dir: &Path, name: Option<&str>, engine: Option<Engine>, server: Option<&str>, ctx: Ctx) -> Result<Self>;
    pub fn clone_project(project: &str, dir: &Path, server: Option<&str>, ctx: Ctx) -> Result<(Self, SyncReport)>;
    pub fn info(&self) -> WorkspaceInfo;
    // one method per workspace op in section 8, same names, arguments in the table's order, e.g.
    pub fn edit(&self, paths: &[String], offline: bool) -> Result<EditReport>;
    pub fn submit(&self, message: &str, paths: &[String], opts: SubmitOpts) -> Result<SubmitReport>;
}
```

GUI backend (`ambar ui`): binds `127.0.0.1` on a random port, opens `http://127.0.0.1:PORT/#token=T`. Every
`/api` request needs header `X-Ambar-Token: T`; `Host` must be `127.0.0.1:PORT` (DNS rebinding).
`POST /api/op` `{"op":"status","dir":"C:/Game","args":{…}}` → the envelope of section 8.
`GET /api/progress` → `{stage,done,total,unit: "bytes"|"files"} | null`; stages: `scan hash upload submit download write clone`. `GET /api/start` → `{servers:[ServerEntry], workspaces:[KnownWorkspace],
hosting: null | {data, name, addresses, port}, tailscale: {installed, running, address|null, dns_name|null}, version}`.
`POST /api/pick-folder` → `{path: string|null}` (native dialog). `POST /api/host` `{data?, name, user, mode}` → starts a server inside this
process, joins it as admin, → `{ok,data: ServerEntry}`; `mode` is `tailscale`, `lan` or `public`. `POST /api/open` `{path}` → shows the file in Explorer/Finder.
`GET /api/file?dir=&path=&change=` → raw bytes (previews; images only).

## 12. Accounts

Every person has a user name and a password; every computer they sign in on has a *session*. An invite creates the
account once; after that a name and a password are enough on any computer.

**Passwords.** NFC-normalised, at least 8 characters and at most 256 bytes, not the user name, not in a short list of the most common ones. Stored
as Argon2id PHC strings (64 MiB, t=2, p=1), computed outside database transactions, at most 4 at once. They never
appear in arguments, logs, error messages, `--json` output, MCP or `config.json`.

**Sessions.** A token is 32 random bytes; the server stores its BLAKE3 hash, a random public `id` for lists, device,
created, last_seen and `expires`. "Keep me signed in": 30 days, extended by use (written at most once an hour);
otherwise 12 hours, not extended. Sessions from before version 2 of the database get 30 days from the upgrade.
Expired sessions are deleted on sight. An unknown, ended or expired token is `unauthorized`: "Sign in again".

**Joining** (`/v1/join`, needs an invite code):
- name unknown → creates the account; `password` is required (`password_required` otherwise).
- the invite is made out to an existing account → `password` must be that account's current one (`bad_login`), so a
  leaked link does not open somebody's account. It cannot be used under another name, which would make a new account
  with that account's role. If the account has no password yet, or the invite is a *reset*
  invite, `password` becomes the new one; a reset also ends all its other sessions.
- a failed attempt does not use up the invite.
- a reset invite is made only for an existing account that was not revoked (`forbidden`), keeps that account's role
  whatever `role` says or is changed to later, and cannot be used under another name. Every new password voids the
  account's other open reset invites. A changed role voids its other invites, which carry the old one.

**Signing in** (`/v1/login`, no token): one answer, `bad_login`, for an unknown name, a wrong password, a disabled
account and an account without a password, after the same Argon2 work. Limits: 10 failures a minute per address
(shared with join) and 10 per account *and* address in 15 minutes; 100 per account in 15 minutes over all addresses
slows that account's sign-ins down to one a second instead of refusing them, so strangers cannot lock a person out.
Sessions already open are never affected.
An attempt counts as a failure from its start and is taken back when it turns out not to be one, so many at once or
hanging up early buy nothing. `/v1/password` and joining an existing account count like signing in. In a slowed-down
account at most a minute's worth of sign-ins wait (`rate_limited` beyond that), and an address that signed in to the
account before does not wait. The counters are in memory (10,000 keys each) and start empty with the server. When they
are full, the keys with the fewest failures go first, so a flood of made-up names does not clear a real counter.

**Changing a password** needs the current one, unless the account has none yet; it ends the account's other sessions.
**Forgotten:** an admin makes a reset invite. The admin of the host PC can run `ambar password reset NAME` there,
which opens the data directory directly (allowed while the server runs; one small transaction). It ends all sessions
of the account. It never upgrades a database: that is for `ambar host`.
**Revoking** also removes the password. **Roles** can be changed by an admin, but the last active admin can neither be
demoted nor revoked.

**The host.** The first `ambar host` in a new data directory needs the admin's password and creates nothing without one
(`password_required`). Later starts ask nothing. A computer that does not know its own server yet is signed in to the
admin's account without a password: whoever has the data directory could reset it anyway.
One host at a time uses a data directory. It holds `<data>/lock` for its whole life, as every older version does, and
takes it before `host.json` or the database are touched. A second one, for example a new version started while the old
one still runs, ends with `already_hosting` and has changed nothing. The same goes for a port that is in use. The host
writes `host-state.json` once it listens and removes only its own.

**Upgrade.** Database version 2 adds the columns; before the step runs, the database is copied to
`ambar.db.before-v2` and flushed; without that copy there is no upgrade. No file is ever overwritten: a good copy of
the same state is used again (after an interrupted upgrade), otherwise the new one is `ambar.db.before-v2-<unix time>`.
The upgrade starts only if nothing was committed since the copy began; otherwise it copies again.
Existing sessions keep working, and `UserInfo.password_set = false` makes the app ask for a
password. The protocol number stays 1: older clients keep working with their token.

**The client** keeps its token in `config.json`; on Windows it is encrypted for the Windows user (DPAPI, stored with a
`dpapi:` prefix; plain tokens are converted at the next write). Signing out ends the session on the server (best
effort when offline) and empties the token, but keeps the address and fingerprint, so that signing in again needs only
name and password.
A server's id is public, so a link to a known id with another certificate is refused (`server_identity`): the client
asks `/v1/info` before it sends a code or a password, and never replaces a pinned certificate. For a server that really
was set up again, `ambar logout --forget` removes the entry first; then the new link works like any other.

**Server link** `ambar://server/<base64url(JSON InviteLink without a code)>`: address and fingerprint, no secret. It
is what a second computer needs besides name and password. `InviteLink::decode` reads both kinds.

| Method and path | Body → reply |
|---|---|
| `POST /v1/login` | `LoginRequest` → `JoinReply` |
| `POST /v1/password` | `PasswordRequest` → `{}` |
| `GET /v1/sessions` | → `[SessionInfo]` of the caller; `?all=1` (admin): everybody's |
| `DELETE /v1/sessions/{id}` | own session, or any for an admin; `current` ends the caller's |
| `POST /v1/users/{name}/role` (admin) | `{ "role": Role }` → `UserInfo` |
| `GET /v1/users` | now for every role: a member may see who else is on the server |

| Op | Args | Data |
|---|---|---|
| `join` | `link, name?, password?, remember?` (default true) | `ServerEntry` |
| `login` | `link? or server?, user, password, remember?` | `ServerEntry` |
| `logout` | `server?, forget?` (also removes the server from this computer) | `{}`, with a `note` if the server did not confirm it |
| `account` | `server?` | `{server: ServerEntry, user: UserInfo}` |
| `set_password` | `server?, current?, new` | `{}` |
| `sessions` · `session_end` | `server?, all?` · `server?, id` | `[SessionInfo]` · `{}` |
| `set_role` | `server?, name, role` | `UserInfo` |
| `invite` | also `reset?: bool` | `InviteReply` |
| `server_link` | `server?` | `{link}` |

CLI: `ambar login [LINK] [--server S] [--user U]`, `logout [--forget]`, `account`, `password`, `password reset NAME [--data DIR]`,
`devices [--all] [--end ID]`, `role NAME ROLE`, `server-link`. Passwords are asked for without echo, or read as one line from standard
input with `--password-stdin` (also for `host` and `join`; for `password` the current one, if there is one, then the new
one, a line each); `login` and `join` also take `--no-remember`, `invite` takes `--reset`. Never an argument or environment variable. None of these
is available through MCP.

## 13. The app

`ambar.exe` without arguments, `ambar ui` and an `ambar://` link open the app: a native window (WebView2 on Windows,
WebKit on macOS) around the local GUI of section 11. On Linux, or without a web view, the browser is used as before.

- One program for both worlds: a console program whose manifest sets `consoleAllocationPolicy=detached`, so
  Windows 11 24H2 opens no console on a double click; on older versions it restarts itself detached.
- One instance per `AMBAR_HOME`: a second start hands its link to the first, which comes to the front.
  If the first is already ending, the second waits for it and takes its place.
- Quitting lets operations that write finish first (starting a server is one); opening Ambar again takes it back.
  Choosing *Quit* again asks whether to stop them; without a window, a second Ctrl-C does not wait.
- The window only ever shows its own origin; other links open in the browser. No developer tools in release builds.
- Closing the window while it hosts keeps it in the notification area (said once); *Quit* there stops the server.
- *Install on this computer* (only when the user presses it, or `ambar setup`): copies the program to
  `~/.ambar/bin`, adds it to the user's PATH and the Start menu, and registers `ambar://`. No administrator rights.
  `ambar setup --remove` undoes exactly that.

Local API besides section 11:

| | |
|---|---|
| `GET /api/app` | `{window, installed, can_install, version, hosting, link: string or null}` |
| `POST /api/app/link` | takes (and clears) the pending `ambar://` link → `{link}` |
| `POST /api/app/install` `{remove?}` | → envelope, `{path}` |
| `POST /api/app/external` `{url}` | opens https links of an allow list (tailscale.com, login.tailscale.com, github.com) in the browser |
| `POST /api/app/notify` `{title, body}` | a system notification, only while the window is not focused |
| `POST /api/app/update` `{do, auto?}` | `do`: `"look"` (default), `"look_now"`, `"install"`, `"restart"`, `"set"` (with `auto`) → envelope, `{auto, latest, available, notes, ready, can_install, can_restart, looked}`, see *Updates* |
| `POST /api/app/quit` | |
| `POST /api/host` | also `password` |
| `GET /api/hosting` | also `error`: null or `{code, message, hint}`: why the server this app should host is not running (it could not start again when the app opened, e.g. because another Ambar serves the same folder or the port is taken, or it stopped by itself). It stays until hosting succeeds; `POST /api/host` `{}` tries again. The app opens normally meanwhile. `GET /api/start` has the same as `hosting_error`. `other_version` (here and in `start.hosting`): another version of Ambar runs the server; quit it, then `POST /api/host` `{}` |
| `GET /api/thumb?dir=&path=&rev=` | a small picture: images scaled in the page; `.uasset`/`.umap`: the PNG or JPEG thumbnail the editor stored in the file, or 404. `rev` (optional): a change number, the file as of that change instead of the working copy; then files over 64 MiB have none |
| `POST /api/open` `{path, mode?}` | `path` is absolute. `mode` `"folder"` (default): shows it in Explorer/Finder. `"file"`: opens a workspace file with its default program, only for an allow list of data types (assets, scenes, models, images, sound, video, text); anything else, and files without a default program, are shown instead → envelope, `{opened: "file" or "folder"}` |

**Updates.** `ambar update` and *Update* in the app replace this program by the latest release on GitHub; nothing is ever
installed without being asked for. `<home>/update.json` holds `{auto, looked, latest}`.
- *Looking* is one request, at most every 20 hours, to `github.com/actinadev/ambar/releases/latest`, whose redirect names
  the version. It sends nothing but the version in the user agent. It can be switched off (`auto: false`), and never
  happens with `AMBAR_NO_UPDATE_CHECK` set. Failing to look is silent, unless somebody asked for it (`look_now`).
- *Installing* downloads the archive of this system and its `.sha256` over HTTPS, checks the sum, unpacks it, starts the
  new program once (`--version` must answer with the expected version), and only then puts it in the place of the
  running one. Whatever fails before leaves the old program as it was. Older versions are never installed.
- The running app goes on until it is restarted (`ready` is the version that waits). *Restart* is a *Quit* that opens the
  app again: operations finish first, and a hosted server is away for a moment. A host started at login or in a
  terminal keeps its version until it is restarted; the app says so (`other_version`).

Op `browse` `{path?}` → `{path, folders: [{name, files, size, changed, locked, incoming}], files: [FileInfo]}`: one folder level, for the file explorer.
