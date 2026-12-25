//! The single operation layer (DESIGN §8). The CLI, the MCP server and the GUI all call [`dispatch`].

use ambar_client::{Ctx, Progress, Workspace};
use ambar_core::model::*;
use ambar_core::{AmbarError, Code, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Every op `dispatch` knows, in the order of the design table. `host` is not here: it runs forever.
pub const OPS: &[&str] = &[
    "status",
    "file_info",
    "files",
    "browse",
    "edit",
    "unlock",
    "sync",
    "submit",
    "revert",
    "resolve",
    "diff",
    "history",
    "show",
    "export",
    "rollback",
    "locks",
    "shelve",
    "shelves",
    "unshelve",
    "shelf_delete",
    "trash",
    "restore",
    "rules",
    "projects",
    "create",
    "clone",
    "join",
    "login",
    "logout",
    "account",
    "set_password",
    "sessions",
    "session_end",
    "set_role",
    "server_link",
    "invite",
    "users",
    "revoke",
    "backup",
    "verify",
    "gc",
    "discord",
    "doctor",
    "ai_setup",
    "plugin_install",
];

#[derive(Clone)]
pub struct OpCtx {
    /// Where relative paths and the workspace search start.
    pub dir: PathBuf,
    pub agent: Option<String>,
    pub progress: Arc<dyn Progress>,
}

impl OpCtx {
    pub fn new(dir: PathBuf, agent: Option<String>) -> Self {
        Self { dir, agent, progress: Arc::new(ambar_client::Silent) }
    }
    fn client(&self) -> Ctx {
        Ctx { agent: self.agent.clone(), progress: self.progress.clone() }
    }
    pub fn workspace(&self) -> Result<Workspace> {
        Workspace::open(&self.dir, self.client())
    }
    fn resolve(&self, p: &str) -> PathBuf {
        let p = Path::new(p);
        if p.is_absolute() { p.to_path_buf() } else { self.dir.join(p) }
    }
}

/// The server for account-level ops: the one named, else the one of the workspace in `ctx.dir`,
/// else the only one joined (the client lists them when there are several).
fn admin(ctx: &OpCtx, server: Option<&str>) -> Result<ambar_client::Remote> {
    ambar_client::admin(server_of(ctx, server).as_deref())
}

fn server_of(ctx: &OpCtx, server: Option<&str>) -> Option<String> {
    server.map(str::trim).filter(|s| !s.is_empty()).map(String::from).or_else(|| {
        let ws = ctx.workspace().ok()?;
        Some(ws.info().server_id).filter(|id| !id.is_empty())
    })
}

/// The entry of that server on this computer, signed in or not.
pub fn server_entry(ctx: &OpCtx, server: Option<&str>) -> Result<ServerEntry> {
    ambar_client::Home::default().server(server_of(ctx, server).as_deref())
}

pub fn default_data_dir() -> PathBuf {
    ambar_client::home().join("server")
}

/// `{"ok":true,"data":…}` or `{"ok":false,"error":…}`.
pub fn envelope(r: &Result<Value>) -> Value {
    match r {
        Ok(data) => json!({"ok": true, "data": data}),
        Err(e) => json!({"ok": false, "error": e}),
    }
}

/// Exit code 3: the op ran but something needs a human (conflicts, skipped or denied files).
pub fn needs_attention(op: &str, data: &Value) -> bool {
    let nonempty = |k: &str| data[k].as_array().is_some_and(|a| !a.is_empty());
    match op {
        "status" => data["conflicts"].as_u64().unwrap_or(0) > 0,
        "edit" | "unlock" => nonempty("denied"),
        "sync" | "clone" => nonempty("conflicts") || nonempty("skipped"),
        "revert" | "resolve" | "rollback" | "unshelve" | "restore" => nonempty("skipped"),
        _ => false,
    }
}

fn one_or_many<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
        Nothing(()),
    }
    Ok(match OneOrMany::deserialize(d)? {
        OneOrMany::One(s) => vec![s],
        OneOrMany::Many(v) => v,
        OneOrMany::Nothing(()) => vec![],
    })
}

fn parse<T: DeserializeOwned>(op: &str, args: Value) -> Result<T> {
    let args = if args.is_null() { json!({}) } else { args };
    serde_json::from_value(args)
        .map_err(|e| AmbarError::invalid(format!("Bad arguments for {op}: {e}")).hint(format!("See `ambar {} --help`.", cli_name(op))))
}

/// [`parse`] for arguments with a password: says what is missing, but does not quote what is there.
fn parse_secret<T: DeserializeOwned>(op: &str, args: Value) -> Result<T> {
    let args = if args.is_null() { json!({}) } else { args };
    serde_json::from_value(args).map_err(|e| {
        let why = e.to_string();
        let why = if why.starts_with("missing field") { why } else { "a value has the wrong type".into() };
        AmbarError::invalid(format!("Bad arguments for {op}: {why}")).hint(format!("See `ambar {} --help`.", cli_name(op)))
    })
}

pub fn cli_name(op: &str) -> String {
    match op {
        "file_info" => "info".into(),
        "ai_setup" => "ai setup".into(),
        "plugin_install" => "plugin install".into(),
        "set_password" => "password".into(),
        "sessions" | "session_end" => "devices".into(),
        "set_role" => "role".into(),
        o => o.replace('_', "-"),
    }
}

fn to_value<T: serde::Serialize>(v: T) -> Result<Value> {
    serde_json::to_value(v).map_err(AmbarError::internal)
}

#[derive(Deserialize)]
struct Paths {
    #[serde(default, deserialize_with = "one_or_many")]
    paths: Vec<String>,
    #[serde(default)]
    offline: bool,
    #[serde(default)]
    force: bool,
}

fn need_paths(op: &str, paths: &[String]) -> Result<()> {
    if paths.is_empty() {
        return Err(AmbarError::invalid(format!("{op} needs at least one path."))
            .hint("Give files or folders, relative to the workspace root, or use --paths-from."));
    }
    Ok(())
}

#[derive(Deserialize)]
struct FilesArgs {
    #[serde(default)]
    filter: Option<String>,
    #[serde(default)]
    limit: Option<u64>,
    #[serde(default)]
    offset: Option<u64>,
}

#[derive(Deserialize)]
struct BrowseArgs {
    #[serde(default)]
    path: Option<String>,
}

#[derive(Deserialize)]
struct SyncArgs {
    #[serde(default, deserialize_with = "one_or_many")]
    paths: Vec<String>,
    #[serde(default)]
    to: Option<u64>,
}

#[derive(Deserialize)]
struct SubmitArgs {
    #[serde(default)]
    message: String,
    #[serde(default, deserialize_with = "one_or_many")]
    paths: Vec<String>,
    #[serde(default)]
    keep_locks: bool,
    #[serde(default)]
    confirm_mass_delete: bool,
}

#[derive(Deserialize)]
struct ResolveArgs {
    #[serde(default, deserialize_with = "one_or_many")]
    paths: Vec<String>,
    using: ambar_client::Using,
}

#[derive(Deserialize)]
struct DiffArgs {
    #[serde(default, deserialize_with = "one_or_many")]
    paths: Vec<String>,
    #[serde(default)]
    change: Option<u64>,
}

#[derive(Deserialize)]
struct HistoryArgs {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
    #[serde(default)]
    before: Option<u64>,
}

#[derive(Deserialize)]
struct ChangeArgs {
    change: u64,
    #[serde(default, deserialize_with = "one_or_many")]
    paths: Vec<String>,
}

#[derive(Deserialize)]
struct ExportArgs {
    path: String,
    change: u64,
    out: String,
}

#[derive(Deserialize)]
struct ShelveArgs {
    #[serde(default)]
    message: String,
    #[serde(default, deserialize_with = "one_or_many")]
    paths: Vec<String>,
}

#[derive(Deserialize)]
struct IdArgs<T> {
    id: T,
    #[serde(default, deserialize_with = "one_or_many")]
    paths: Vec<String>,
}

#[derive(Deserialize)]
struct RulesArgs {
    #[serde(default, deserialize_with = "one_or_many")]
    add: Vec<String>,
    #[serde(default, deserialize_with = "one_or_many")]
    remove: Vec<String>,
    #[serde(default)]
    engine: Option<Engine>,
}

#[derive(Deserialize)]
struct ServerArg {
    #[serde(default)]
    server: Option<String>,
}

#[derive(Deserialize)]
struct CreateArgs {
    #[serde(default)]
    dir: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    engine: Option<Engine>,
    #[serde(default)]
    server: Option<String>,
}

#[derive(Deserialize)]
struct CloneArgs {
    project: String,
    #[serde(default)]
    dir: Option<String>,
    #[serde(default)]
    server: Option<String>,
}

#[derive(Deserialize)]
struct JoinArgs {
    link: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    password: Option<Secret>,
    #[serde(default)]
    remember: Option<bool>,
}

#[derive(Deserialize)]
struct LogoutArgs {
    #[serde(default)]
    server: Option<String>,
    #[serde(default)]
    forget: Option<bool>,
}

#[derive(Deserialize)]
struct LoginArgs {
    #[serde(default)]
    link: Option<String>,
    #[serde(default)]
    server: Option<String>,
    #[serde(default)]
    user: Option<String>,
    password: Secret,
    #[serde(default)]
    remember: Option<bool>,
}

#[derive(Deserialize)]
struct PasswordArgs {
    #[serde(default)]
    server: Option<String>,
    #[serde(default)]
    current: Option<Secret>,
    new: Secret,
}

#[derive(Deserialize)]
struct SessionsArgs {
    #[serde(default)]
    server: Option<String>,
    #[serde(default)]
    all: Option<bool>,
}

#[derive(Deserialize)]
struct SessionEndArgs {
    #[serde(default)]
    server: Option<String>,
    id: String,
}

#[derive(Deserialize)]
struct RoleArgs {
    #[serde(default)]
    server: Option<String>,
    name: String,
    role: Role,
}

#[derive(Deserialize)]
struct InviteArgs {
    name: String,
    #[serde(default)]
    role: Option<Role>,
    #[serde(default)]
    days: Option<u32>,
    #[serde(default)]
    reset: Option<bool>,
    #[serde(default)]
    server: Option<String>,
}

#[derive(Deserialize)]
struct NameArgs {
    name: String,
    #[serde(default)]
    server: Option<String>,
}

#[derive(Deserialize)]
struct BackupArgs {
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    daily: Option<bool>,
    #[serde(default)]
    data: Option<String>,
}

#[derive(Deserialize)]
struct DataArgs {
    #[serde(default)]
    data: Option<String>,
}

/// The data directory of the server this computer hosts, unless another one is given.
fn data_dir(ctx: &OpCtx, data: Option<&str>) -> PathBuf {
    data.map(|d| ctx.resolve(d)).unwrap_or_else(crate::host::hosted_data_dir)
}

#[derive(Deserialize)]
struct DirArg {
    #[serde(default)]
    dir: Option<String>,
    #[serde(default)]
    engine: Option<Engine>,
}

pub fn dispatch(op: &str, args: Value, ctx: &OpCtx) -> Result<Value> {
    match op {
        "status" => {
            let a: Paths = parse(op, args)?;
            to_value(ctx.workspace()?.status(&a.paths, a.offline)?)
        }
        "file_info" => {
            let a: Paths = parse(op, args)?;
            need_paths(op, &a.paths)?;
            to_value(ctx.workspace()?.file_info(&a.paths)?)
        }
        "files" => {
            let a: FilesArgs = parse(op, args)?;
            let filter = a.filter.as_deref().map(str::trim).filter(|f| !f.is_empty());
            to_value(ctx.workspace()?.files(filter, a.limit.unwrap_or(200), a.offset.unwrap_or(0))?)
        }
        "browse" => {
            let a: BrowseArgs = parse(op, args)?;
            to_value(ctx.workspace()?.browse(a.path.as_deref())?)
        }
        "edit" => {
            let a: Paths = parse(op, args)?;
            need_paths(op, &a.paths)?;
            let r = ctx.workspace()?.edit(&a.paths, a.offline)?;
            all_denied("checked out", r)
        }
        "unlock" => {
            let a: Paths = parse(op, args)?;
            need_paths(op, &a.paths)?;
            let r = ctx.workspace()?.unlock(&a.paths, a.force)?;
            all_denied("unlocked", r)
        }
        "sync" => {
            let a: SyncArgs = parse(op, args)?;
            to_value(ctx.workspace()?.sync(&a.paths, a.to)?)
        }
        "submit" => {
            let a: SubmitArgs = parse(op, args)?;
            if a.message.trim().is_empty() {
                return Err(AmbarError::invalid("A submit needs a message.")
                    .hint("Describe the change: ambar submit -m \"Fix the door collision\""));
            }
            let opts = ambar_client::SubmitOpts { keep_locks: a.keep_locks, confirm_mass_delete: a.confirm_mass_delete };
            to_value(ctx.workspace()?.submit(&a.message, &a.paths, opts)?)
        }
        "revert" => {
            let a: Paths = parse(op, args)?;
            need_paths(op, &a.paths)?;
            to_value(ctx.workspace()?.revert(&a.paths)?)
        }
        "resolve" => {
            let a: ResolveArgs = parse(op, args)?;
            need_paths(op, &a.paths)?;
            to_value(ctx.workspace()?.resolve(&a.paths, a.using)?)
        }
        "diff" => {
            let a: DiffArgs = parse(op, args)?;
            to_value(ctx.workspace()?.diff(&a.paths, a.change)?)
        }
        "history" => {
            let a: HistoryArgs = parse(op, args)?;
            to_value(ctx.workspace()?.history(a.path.as_deref(), a.limit, a.before)?)
        }
        "show" => {
            let a: ChangeArgs = parse(op, args)?;
            to_value(ctx.workspace()?.show(a.change)?)
        }
        "export" => {
            let a: ExportArgs = parse(op, args)?;
            let out = ctx.resolve(&a.out);
            let ws = ctx.workspace()?;
            let size = ws.export(&a.path, a.change, &out)?;
            Ok(json!({"path": a.path, "out": out, "size": size}))
        }
        "rollback" => {
            let a: ChangeArgs = parse(op, args)?;
            to_value(ctx.workspace()?.rollback(a.change, &a.paths)?)
        }
        "locks" => to_value(ctx.workspace()?.locks()?),
        "shelve" => {
            let a: ShelveArgs = parse(op, args)?;
            if a.message.trim().is_empty() {
                return Err(AmbarError::invalid("A shelf needs a message.").hint("ambar shelve -m \"Half-done door\""));
            }
            to_value(ctx.workspace()?.shelve(&a.message, &a.paths)?)
        }
        "shelves" => to_value(ctx.workspace()?.shelves()?),
        "unshelve" => {
            let a: IdArgs<i64> = parse(op, args)?;
            to_value(ctx.workspace()?.unshelve(a.id)?)
        }
        "shelf_delete" => {
            let a: IdArgs<i64> = parse(op, args)?;
            ctx.workspace()?.shelf_delete(a.id)?;
            Ok(json!({}))
        }
        "trash" => to_value(ctx.workspace()?.trash()?),
        "restore" => {
            let a: IdArgs<String> = parse(op, args)?;
            to_value(ctx.workspace()?.restore(&a.id, &a.paths)?)
        }
        "rules" => {
            let a: RulesArgs = parse(op, args)?;
            let ws = ctx.workspace()?;
            to_value(match a.engine {
                Some(e) => ws.set_engine(e)?,
                None => ws.rules(&a.add, &a.remove)?,
            })
        }
        "projects" => {
            let a: ServerArg = parse(op, args)?;
            to_value(admin(ctx, a.server.as_deref())?.projects()?)
        }
        "create" => {
            let a: CreateArgs = parse(op, args)?;
            let dir = a.dir.as_deref().map(|d| ctx.resolve(d)).unwrap_or_else(|| ctx.dir.clone());
            let ws = Workspace::create(&dir, a.name.as_deref(), a.engine, a.server.as_deref(), ctx.client())?;
            to_value(ws.info())
        }
        "clone" => {
            let a: CloneArgs = parse(op, args)?;
            let dir = ctx.resolve(a.dir.as_deref().unwrap_or(&a.project));
            let (_, report) = Workspace::clone_project(&a.project, &dir, a.server.as_deref(), ctx.client())?;
            let mut v = to_value(report)?;
            v["root"] = json!(dir);
            Ok(v)
        }
        "join" => {
            let a: JoinArgs = parse_secret(op, args)?;
            let home = ambar_client::Home::default();
            to_value(home.join(&a.link, a.name.as_deref(), a.password.as_ref(), a.remember.unwrap_or(true))?)
        }
        "login" => {
            let a: LoginArgs = parse_secret(op, args)?;
            let link = a.link.as_deref().map(str::trim).filter(|l| !l.is_empty());
            let server = if link.is_some() { None } else { server_of(ctx, a.server.as_deref()) };
            to_value(ambar_client::Home::default().login(&ambar_client::Login {
                link,
                server: server.as_deref(),
                user: a.user.as_deref(),
                password: &a.password,
                remember: a.remember.unwrap_or(true),
            })?)
        }
        "logout" => {
            let a: LogoutArgs = parse(op, args)?;
            logout(ctx, a.server.as_deref(), a.forget.unwrap_or(false))
        }
        "account" => {
            let a: ServerArg = parse(op, args)?;
            let (server, user) = ambar_client::Home::default().account(server_of(ctx, a.server.as_deref()).as_deref())?;
            Ok(json!({"server": server, "user": user}))
        }
        "set_password" => {
            let a: PasswordArgs = parse_secret(op, args)?;
            admin(ctx, a.server.as_deref())?.set_password(a.current.as_ref(), &a.new)?;
            Ok(json!({}))
        }
        "sessions" => {
            let a: SessionsArgs = parse(op, args)?;
            to_value(admin(ctx, a.server.as_deref())?.sessions(a.all.unwrap_or(false))?)
        }
        "session_end" => {
            let a: SessionEndArgs = parse(op, args)?;
            if a.id == "current" {
                return logout(ctx, a.server.as_deref(), false);
            }
            admin(ctx, a.server.as_deref())?.end_session(&a.id)?;
            Ok(json!({}))
        }
        "set_role" => {
            let a: RoleArgs = parse(op, args)?;
            to_value(admin(ctx, a.server.as_deref())?.set_role(&a.name, a.role)?)
        }
        "server_link" => {
            let a: ServerArg = parse(op, args)?;
            let entry = server_entry(ctx, a.server.as_deref())?;
            // This computer's own entry only knows the way that stays inside it.
            let at = crate::host::hosted_here(&entry.server_id);
            Ok(json!({"link": ambar_client::Home::default().server_link(Some(&entry.server_id), at)?}))
        }
        "invite" => {
            let a: InviteArgs = parse(op, args)?;
            let req = InviteRequest { name: a.name, role: a.role.unwrap_or(Role::Member), days: a.days, reset: a.reset.unwrap_or(false) };
            to_value(admin(ctx, a.server.as_deref())?.invite(&req)?)
        }
        "users" => {
            let a: ServerArg = parse(op, args)?;
            to_value(admin(ctx, a.server.as_deref())?.users()?)
        }
        "revoke" => {
            let a: NameArgs = parse(op, args)?;
            admin(ctx, a.server.as_deref())?.revoke(&a.name)?;
            Ok(json!({}))
        }
        "backup" => {
            let a: BackupArgs = parse(op, args)?;
            crate::daily::op(&data_dir(ctx, a.data.as_deref()), a.to.map(|t| ctx.resolve(&t)), a.daily)
        }
        "verify" | "gc" => {
            let a: DataArgs = parse(op, args)?;
            let data = data_dir(ctx, a.data.as_deref());
            to_value(if op == "verify" { ambar_server::maintenance::verify(&data)? } else { ambar_server::maintenance::gc(&data)? })
        }
        "discord" => {
            let a: crate::discord::Args = parse_secret(op, args)?;
            crate::discord::op(&data_dir(ctx, a.data.as_deref()), a)
        }
        "doctor" => to_value(crate::doctor::run(ctx)),
        "ai_setup" => {
            let a: DirArg = parse(op, args)?;
            let root = match a.dir {
                Some(d) => ctx.resolve(&d),
                None => workspace_root(ctx),
            };
            let written = crate::aisetup::setup(&root)?;
            Ok(json!({"written": written}))
        }
        "plugin_install" => {
            let a: DirArg = parse(op, args)?;
            let root = match a.dir {
                Some(d) => ctx.resolve(&d),
                None => workspace_root(ctx),
            };
            // The plugin belongs in the game project's folder, which may be inside the workspace root.
            let (found, sub) = ambar_core::rules::find_engine(&root);
            let engine = a.engine.unwrap_or(found);
            let root = if engine == found && !sub.is_empty() { root.join(sub) } else { root };
            let (written, next) = crate::plugins::install(&root, engine)?;
            Ok(json!({"written": written, "next": next, "engine": engine}))
        }
        "host" => Err(AmbarError::invalid("host runs until stopped; start it with `ambar host` or from the app.")),
        _ => Err(AmbarError::invalid(format!("Unknown operation {op:?}.")).hint(format!("Known operations: {}", OPS.join(", ")))),
    }
}

/// The workspace root above `ctx.dir`, or `ctx.dir` itself outside a workspace.
pub fn workspace_root(ctx: &OpCtx) -> PathBuf {
    ctx.workspace().map(|w| w.root().to_path_buf()).unwrap_or_else(|_| ctx.dir.clone())
}

/// Signs this computer out, and with `forget` removes the server from it. That works offline, with a
/// word about it.
fn logout(ctx: &OpCtx, server: Option<&str>, forget: bool) -> Result<Value> {
    let (home, server) = (ambar_client::Home::default(), server_of(ctx, server));
    let told = if forget { home.forget(server.as_deref())? } else { home.logout(server.as_deref())? };
    Ok(if told {
        json!({})
    } else {
        json!({"note": "The server did not confirm it, so it may still list this computer as signed in. That entry cannot be used from here any more."})
    })
}

/// Nothing done and something denied: report it as an error, with the most telling code.
fn all_denied(verb: &str, mut r: EditReport) -> Result<Value> {
    // Reasons get extended with "; …" after a full stop; keep the sentence readable.
    for d in &mut r.denied {
        d.message = d.message.replace(".;", ";");
    }
    if r.done.is_empty() && !r.denied.is_empty() {
        let code = r.denied[0].code;
        let code = if r.denied.iter().all(|d| d.code == code) { code } else { Code::Locked };
        let n = r.denied.len();
        let first = &r.denied[0];
        let message = if n == 1 {
            format!("{} could not be {verb}: {}", first.path, first.message)
        } else {
            format!("{n} files could not be {verb}; first: {}: {}", first.path, first.message)
        };
        let hint = match code {
            Code::Locked => "Pick another file, or wait for their submit; `ambar locks` lists every lock.",
            Code::Outdated => "Your copy is older and modified here. Run `ambar sync` first, then try again.",
            _ => "See the paths for the reason of each file.",
        };
        return Err(AmbarError::new(code, message).hint(hint).paths(r.denied));
    }
    to_value(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_accept_string_or_list() {
        let a: Paths = parse("edit", json!({"paths": "a.png"})).unwrap();
        assert_eq!(a.paths, vec!["a.png"]);
        let a: Paths = parse("edit", json!({"paths": ["a", "b"], "offline": true})).unwrap();
        assert_eq!(a.paths.len(), 2);
        assert!(a.offline);
        let a: Paths = parse("status", Value::Null).unwrap();
        assert!(a.paths.is_empty());
        assert!(parse::<ExportArgs>("export", json!({})).is_err());
    }

    #[test]
    fn all_denied_is_an_error() {
        let denied = vec![PathProblem { path: "a.uasset".into(), code: Code::Locked, message: "held by ayse".into() }];
        let e = all_denied("checked out", EditReport { denied: denied.clone(), ..Default::default() }).unwrap_err();
        assert_eq!(e.code, Code::Locked);
        assert_eq!(e.paths.len(), 1);
        let ok = all_denied("checked out", EditReport { done: vec!["b".into()], denied, ..Default::default() }).unwrap();
        assert!(needs_attention("edit", &ok));
    }

    /// An error may end up in a log or a chat; what was typed as a password must not.
    #[test]
    fn password_arguments_are_not_quoted() {
        let ctx = OpCtx::new(std::env::temp_dir(), None);
        for (op, args) in [
            ("login", json!({"link": "x", "user": "u", "password": 90210123})),
            ("login", json!({"password": ["90210123"]})),
            ("join", json!({"link": "x", "password": {"90210123": 1}})),
            ("set_password", json!({"current": "90210123", "new": 90210123})),
            ("set_password", json!({"current": "90210123"})),
            ("discord", json!({"webhook": ["90210123"]})),
            ("discord", json!({"lang": "90210123"})),
        ] {
            let e = dispatch(op, args, &ctx).unwrap_err();
            assert!(!serde_json::to_string(&e).unwrap().contains("90210123"), "{op}: {e:?}");
        }
        let a: LoginArgs = parse_secret("login", json!({"password": "90210123"})).unwrap();
        assert!(!format!("{:?}", a.password).contains("90210123"));
    }

    #[test]
    fn unknown_op() {
        let ctx = OpCtx::new(std::env::temp_dir(), None);
        assert_eq!(dispatch("nope", json!({}), &ctx).unwrap_err().code, Code::Invalid);
    }
}
