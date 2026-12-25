//! Command line: clap definitions, argument → op translation, and human output.

use crate::host::{Host, HostOptions, HostSummary, Mode};
use crate::ops::{self, OpCtx};
use crate::term::{self, Style, Term};
use ambar_core::model::*;
use ambar_core::{AmbarError, Code, Result};
use clap::{Args, Parser, Subcommand};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Parser, Debug)]
#[command(
    name = "ambar",
    version,
    about = "Version control for small game teams: one binary, enforced locks on binary assets, AI-ready.",
    after_help = "Run `ambar` without arguments to open the app.\nStart: `ambar host` on the computer that keeps the files, `ambar invite NAME` for each friend."
)]
pub struct Cli {
    /// Print one JSON envelope {"ok", "data" | "error"} instead of text.
    #[arg(long, global = true)]
    pub json: bool,
    /// Run as if started in DIR.
    #[arg(short = 'C', long = "dir", global = true, value_name = "DIR")]
    pub dir: Option<PathBuf>,
    /// Mark locks and changes as made by this AI agent.
    #[arg(long, global = true, env = "AMBAR_AGENT", value_name = "NAME")]
    pub agent: Option<String>,
    #[command(subcommand)]
    pub cmd: Option<Cmd>,
}

#[derive(Args, Debug, Default)]
pub struct PathArgs {
    /// Files, folders or globs; relative to the current folder.
    #[arg(value_name = "PATH")]
    pub paths: Vec<String>,
    /// Read more paths from a file, one per line (`-` = standard input).
    #[arg(long, value_name = "FILE|-")]
    pub paths_from: Option<String>,
}

#[derive(Args, Debug)]
pub struct ServerArg {
    /// Server id or name, when this computer has joined several.
    #[arg(long)]
    pub server: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum Cmd {
    /// What changed here, what is checked out, what is new on the server.
    Status {
        #[command(flatten)]
        paths: PathArgs,
        /// Do not contact the server.
        #[arg(long)]
        offline: bool,
    },
    /// Details of single files: revision, lock, state.
    Info {
        #[command(flatten)]
        paths: PathArgs,
    },
    /// List tracked files, optionally those whose path contains FILTER (a glob if it has `*`).
    Files {
        filter: Option<String>,
        #[arg(short = 'n', long, default_value_t = 200)]
        limit: u64,
        #[arg(long, default_value_t = 0)]
        offset: u64,
    },
    /// Check out files: lock them on the server and make them writable.
    #[command(visible_alias = "checkout")]
    Edit {
        #[command(flatten)]
        paths: PathArgs,
        /// Without the server: only make the files writable.
        #[arg(long)]
        offline: bool,
    },
    /// Release locks without submitting (local edits stay).
    Unlock {
        #[command(flatten)]
        paths: PathArgs,
        /// Admins: release someone else's lock.
        #[arg(long)]
        force: bool,
    },
    /// Get the latest changes from the server.
    #[command(visible_aliases = ["get", "pull"])]
    Sync {
        #[command(flatten)]
        paths: PathArgs,
        /// Go to this change instead of the latest.
        #[arg(long, value_name = "CHANGE")]
        to: Option<u64>,
    },
    /// Send your changes to the server as one change.
    #[command(visible_alias = "commit")]
    Submit {
        /// What changed and why.
        #[arg(short, long)]
        message: String,
        #[command(flatten)]
        paths: PathArgs,
        /// Keep the files checked out.
        #[arg(long)]
        keep_locks: bool,
        /// Allow deleting more than 50 files and 20% of the project.
        #[arg(long)]
        confirm_mass_delete: bool,
    },
    /// Undo local changes (they go to the Ambar trash) and release locks.
    Revert {
        #[command(flatten)]
        paths: PathArgs,
    },
    /// Settle conflicts after a sync.
    Resolve {
        #[command(flatten)]
        paths: PathArgs,
        /// mine: keep my version; theirs: take the server's (mine goes to the trash);
        /// merged: I edited the file by hand.
        #[arg(long, value_enum, group = "how")]
        using: Option<UsingArg>,
        /// Same as --using mine.
        #[arg(long, group = "how", hide = true)]
        mine: bool,
        /// Same as --using theirs.
        #[arg(long, group = "how", hide = true)]
        theirs: bool,
        /// Same as --using merged.
        #[arg(long, group = "how", hide = true)]
        merged: bool,
    },
    /// Show differences of local changes or of a submitted change.
    Diff {
        #[command(flatten)]
        paths: PathArgs,
        #[arg(long)]
        change: Option<u64>,
    },
    /// List changes, of the project or of one file.
    #[command(visible_alias = "log")]
    History {
        path: Option<String>,
        #[arg(short = 'n', long)]
        limit: Option<u32>,
        /// Only changes before this one.
        #[arg(long)]
        before: Option<u64>,
    },
    /// One change in detail.
    Show { change: u64 },
    /// Write a file as of a change to another place.
    Export {
        path: String,
        #[arg(long)]
        change: u64,
        #[arg(short, long)]
        out: String,
    },
    /// Bring back the state of an older change as local changes to review and submit.
    Rollback {
        change: u64,
        #[command(flatten)]
        paths: PathArgs,
    },
    /// Who has which file checked out.
    Locks,
    /// Park changes on the server without submitting them.
    Shelve {
        #[arg(short, long)]
        message: String,
        #[command(flatten)]
        paths: PathArgs,
    },
    /// List shelves.
    Shelves,
    /// Bring a shelf's files into this workspace.
    Unshelve { id: i64 },
    /// Delete a shelf.
    #[command(name = "shelf-delete", alias = "shelf_delete")]
    ShelfDelete { id: i64 },
    /// Overwritten or reverted work kept by Ambar.
    Trash,
    /// Restore files from the trash.
    Restore {
        id: String,
        #[command(flatten)]
        paths: PathArgs,
    },
    /// Show or change which files need a lock (admins change).
    Rules {
        #[arg(long, value_name = "PATTERN")]
        add: Vec<String>,
        #[arg(long, value_name = "PATTERN")]
        remove: Vec<String>,
        /// Add the lock and ignore rules of a game engine.
        #[arg(long, value_name = "ENGINE", conflicts_with_all = ["add", "remove"])]
        engine: Option<EngineArg>,
    },
    /// Projects on a server.
    Projects {
        #[command(flatten)]
        server: ServerArg,
    },
    /// Turn a folder into a new project on the server (nothing is submitted yet).
    Create {
        /// The game folder (default: the current one).
        #[arg(value_name = "DIR")]
        folder: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, value_enum)]
        engine: Option<EngineArg>,
        #[command(flatten)]
        server: ServerArg,
    },
    /// Get a project into a new folder.
    Clone {
        project: String,
        /// New folder (default: the project name).
        #[arg(value_name = "DIR")]
        folder: Option<String>,
        #[command(flatten)]
        server: ServerArg,
    },
    /// Use an invite link.
    Join {
        link: String,
        /// Your user name (default: the invited one).
        #[arg(long)]
        name: Option<String>,
        /// Sign out by itself after 12 hours.
        #[arg(long)]
        no_remember: bool,
        /// Read the password from a line of standard input instead of asking.
        #[arg(long)]
        password_stdin: bool,
    },
    /// Sign in with your user name and password.
    Login {
        /// A server link (`ambar server-link`), on a computer that does not know the server yet.
        link: Option<String>,
        /// Server id or name, when this computer knows several.
        #[arg(long, conflicts_with = "link")]
        server: Option<String>,
        /// Your user name (default: who was signed in last).
        #[arg(long)]
        user: Option<String>,
        /// Sign out by itself after 12 hours.
        #[arg(long)]
        no_remember: bool,
        /// Read the password from a line of standard input instead of asking.
        #[arg(long)]
        password_stdin: bool,
    },
    /// Sign this computer out. The server stays known.
    Logout {
        #[command(flatten)]
        server: ServerArg,
        /// Also remove the server from this computer, with the certificate it is recognised by. Needed before joining a
        /// server that was set up again.
        #[arg(long)]
        forget: bool,
    },
    /// Who you are signed in as.
    Account {
        #[command(flatten)]
        server: ServerArg,
    },
    /// Change your password. Signs your other computers out.
    #[command(args_conflicts_with_subcommands = true)]
    Password {
        #[command(flatten)]
        server: ServerArg,
        /// Read from standard input instead of asking: the current password (if there is one), then the new one, a line each.
        #[arg(long)]
        password_stdin: bool,
        #[command(subcommand)]
        cmd: Option<PasswordCmd>,
    },
    /// The computers signed in to your account.
    Devices {
        /// Everybody's (admins).
        #[arg(long)]
        all: bool,
        /// Sign out the one with this id.
        #[arg(long, value_name = "ID", conflicts_with = "all")]
        end: Option<String>,
        #[command(flatten)]
        server: ServerArg,
    },
    /// Change what a user may do (admins).
    Role {
        name: String,
        #[arg(value_enum)]
        role: RoleArg,
        #[command(flatten)]
        server: ServerArg,
    },
    /// A link for signing in on another computer. It holds the address, not a password.
    #[command(name = "server-link", alias = "server_link")]
    ServerLink {
        #[command(flatten)]
        server: ServerArg,
    },
    /// Run a server on this computer (first run sets it up).
    Host(HostArgs),
    /// Create an invite link for a friend.
    Invite {
        name: String,
        #[arg(long, value_enum, default_value = "member")]
        role: RoleArg,
        /// Valid for this many days (default 7).
        #[arg(long)]
        days: Option<u32>,
        /// For somebody who forgot the password: the link sets a new one and signs their other computers out.
        #[arg(long, conflicts_with = "role")]
        reset: bool,
        #[command(flatten)]
        server: ServerArg,
    },
    /// Users of a server.
    Users {
        #[command(flatten)]
        server: ServerArg,
    },
    /// Remove a user's access.
    Revoke {
        name: String,
        #[command(flatten)]
        server: ServerArg,
    },
    /// Copy the server's data (incremental, safe while it runs).
    Backup {
        /// The folder of the backup, best on another disk.
        #[arg(long, value_name = "DIR", required_unless_present = "stop_daily")]
        to: Option<String>,
        /// Also make one there every day while the server runs.
        #[arg(long, requires = "to")]
        daily: bool,
        /// Make no more daily backups. The ones there are stay.
        #[arg(long, conflicts_with_all = ["to", "daily"])]
        stop_daily: bool,
        #[arg(long)]
        data: Option<String>,
    },
    /// Announce every submit in a Discord channel.
    Discord {
        /// Data directory (default: the one this computer hosts).
        #[arg(long, global = true)]
        data: Option<String>,
        #[command(subcommand)]
        cmd: Option<DiscordCmd>,
    },
    /// Check every stored chunk and file of the server.
    Verify {
        #[arg(long)]
        data: Option<String>,
    },
    /// Remove unreferenced data (server must be stopped).
    Gc {
        #[arg(long)]
        data: Option<String>,
    },
    /// Find and explain problems.
    Doctor,
    /// Set up AI coding agents.
    Ai {
        #[command(subcommand)]
        cmd: AiCmd,
    },
    /// Engine plugins.
    Plugin {
        #[command(subcommand)]
        cmd: PluginCmd,
    },
    /// Start `ambar host` automatically at login.
    Service {
        #[command(subcommand)]
        cmd: ServiceCmd,
    },
    /// MCP server for AI agents, on standard input/output.
    Mcp,
    /// Install Ambar for this Windows user: command, Start menu, ambar:// links. No administrator rights.
    Setup {
        /// Undo the installation. Servers, projects and settings stay.
        #[arg(long)]
        remove: bool,
    },
    /// Replace this program by the latest release of Ambar.
    Update {
        /// Only look whether there is a new one.
        #[arg(long)]
        check: bool,
    },
    /// Open the app.
    Ui {
        #[arg(long, default_value_t = 0)]
        port: u16,
        #[arg(long, hide = true)]
        no_browser: bool,
    },
}

#[derive(Args, Debug, Default)]
pub struct HostArgs {
    /// Data directory (default: ~/.ambar/server).
    #[arg(long)]
    pub data: Option<PathBuf>,
    /// Server name shown to friends (default: computer name).
    #[arg(long)]
    pub name: Option<String>,
    /// Your user name (first run).
    #[arg(long)]
    pub user: Option<String>,
    #[arg(long)]
    pub port: Option<u16>,
    /// Also listen on the local network.
    #[arg(long, conflicts_with_all = ["public", "private"])]
    pub lan: bool,
    /// Listen on every interface, for port forwarding. Prefer Tailscale.
    #[arg(long, conflicts_with = "private")]
    pub public: bool,
    /// Back to the default: this computer and Tailscale only.
    #[arg(long)]
    pub private: bool,
    /// Extra address to put in invites (DNS name or public IP). Repeatable; replaces the saved list.
    #[arg(long = "address", value_name = "ADDRESS")]
    pub address: Vec<String>,
    /// Read your password from a line of standard input instead of asking (first run).
    #[arg(long)]
    pub password_stdin: bool,
}

#[derive(Subcommand, Debug)]
pub enum PasswordCmd {
    /// On the computer that runs the server: give somebody a new password without the old one.
    Reset {
        name: String,
        /// Data directory (default: the one this computer hosts).
        #[arg(long)]
        data: Option<PathBuf>,
        /// Read the new password from a line of standard input instead of asking.
        #[arg(long)]
        password_stdin: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum DiscordCmd {
    /// Connect a channel. Asks for its webhook URL: in Discord, channel settings, Integrations, Webhooks.
    Connect {
        /// The language of the announcements (default: en, or the one from before).
        #[arg(long, value_enum)]
        lang: Option<crate::discord::Lang>,
        /// Read the webhook URL from a line of standard input instead of asking.
        #[arg(long)]
        webhook_stdin: bool,
    },
    /// Post a test message.
    Test,
    /// Announce nothing any more.
    Off,
}

#[derive(Subcommand, Debug)]
pub enum AiCmd {
    /// Write .mcp.json and AGENTS.md so AI agents use Ambar correctly.
    Setup {
        #[arg(value_name = "DIR")]
        folder: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum PluginCmd {
    /// Copy the engine plugin into this project.
    Install {
        #[arg(long, value_enum)]
        engine: Option<EngineArg>,
    },
}

#[derive(Subcommand, Debug)]
pub enum ServiceCmd {
    Install {
        #[arg(long)]
        data: Option<PathBuf>,
    },
    Uninstall,
    Status,
}

#[derive(clap::ValueEnum, Clone, Copy, Debug)]
pub enum EngineArg {
    Unreal,
    Unity,
    Godot,
    Other,
}

#[derive(clap::ValueEnum, Clone, Copy, Debug)]
pub enum UsingArg {
    Mine,
    Theirs,
    Merged,
}

#[derive(clap::ValueEnum, Clone, Copy, Debug)]
pub enum RoleArg {
    Viewer,
    Member,
    Admin,
}

fn engine_json(e: Option<EngineArg>) -> Value {
    e.map(|e| json!(format!("{e:?}").to_lowercase())).unwrap_or(Value::Null)
}

// ───────────────────────────── paths ─────────────────────────────

/// Workspace root above `dir`, found lexically by its `.ambar` folder.
fn find_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors().find(|d| d.join(".ambar").is_dir()).map(Path::to_path_buf)
}

/// CLI paths are relative to the current folder; ops want them relative to the workspace root.
/// Globs survive because nothing here touches the disk.
pub fn to_project_paths(cwd: &Path, args: &[String]) -> Vec<String> {
    let Some(root) = find_root(cwd) else { return args.to_vec() };
    let prefix: Vec<String> = match cwd.strip_prefix(&root) {
        Ok(rel) => rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect(),
        Err(_) => return args.to_vec(),
    };
    args.iter()
        .map(|a| {
            if Path::new(a).is_absolute() {
                return a.clone();
            }
            let mut segs = prefix.clone();
            for s in a.split(['/', '\\']) {
                match s {
                    "" | "." => {}
                    ".." => {
                        segs.pop();
                    }
                    s => segs.push(s.to_string()),
                }
            }
            if segs.is_empty() { ".".into() } else { segs.join("/") }
        })
        .collect()
}

fn read_paths(p: &PathArgs, cwd: &Path) -> Result<Vec<String>> {
    let mut all = p.paths.clone();
    if let Some(from) = &p.paths_from {
        let text = if from == "-" {
            std::io::read_to_string(std::io::stdin())?
        } else {
            let f = if Path::new(from).is_absolute() { PathBuf::from(from) } else { cwd.join(from) };
            std::fs::read_to_string(&f).map_err(|e| AmbarError::invalid(format!("Cannot read --paths-from {}: {e}", f.display())))?
        };
        all.extend(text.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from));
    }
    Ok(to_project_paths(cwd, &all))
}

/// Translates a command into an op and its JSON arguments.
pub fn to_op(cmd: &Cmd, cwd: &Path) -> Result<(&'static str, Value)> {
    let p = |a: &PathArgs| read_paths(a, cwd);
    let one = |s: &str| to_project_paths(cwd, &[s.to_string()]).remove(0);
    Ok(match cmd {
        Cmd::Status { paths, offline } => ("status", json!({"paths": p(paths)?, "offline": offline})),
        Cmd::Info { paths } => ("file_info", json!({"paths": p(paths)?})),
        Cmd::Files { filter, limit, offset } => ("files", json!({"filter": filter, "limit": limit, "offset": offset})),
        Cmd::Edit { paths, offline } => ("edit", json!({"paths": p(paths)?, "offline": offline})),
        Cmd::Unlock { paths, force } => ("unlock", json!({"paths": p(paths)?, "force": force})),
        Cmd::Sync { paths, to } => ("sync", json!({"paths": p(paths)?, "to": to})),
        Cmd::Submit { message, paths, keep_locks, confirm_mass_delete } => (
            "submit",
            json!({"message": message, "paths": p(paths)?, "keep_locks": keep_locks, "confirm_mass_delete": confirm_mass_delete}),
        ),
        Cmd::Revert { paths } => ("revert", json!({"paths": p(paths)?})),
        Cmd::Resolve { paths, using, mine, theirs, merged } => {
            let using = match (using, mine, theirs, merged) {
                (Some(u), ..) => format!("{u:?}").to_lowercase(),
                (_, true, _, _) => "mine".into(),
                (_, _, true, _) => "theirs".into(),
                (_, _, _, true) => "merged".into(),
                _ => {
                    return Err(AmbarError::invalid("Say how to resolve: --using mine, theirs or merged.")
                        .hint("mine keeps your file, theirs takes the server's, merged after editing it by hand: ambar resolve <path> --using mine"));
                }
            };
            ("resolve", json!({"paths": p(paths)?, "using": using}))
        }
        Cmd::Diff { paths, change } => ("diff", json!({"paths": p(paths)?, "change": change})),
        Cmd::History { path, limit, before } => {
            ("history", json!({"path": path.as_deref().map(one), "limit": limit.unwrap_or(30), "before": before}))
        }
        Cmd::Show { change } => ("show", json!({"change": change})),
        Cmd::Export { path, change, out } => ("export", json!({"path": one(path), "change": change, "out": out})),
        Cmd::Rollback { change, paths } => ("rollback", json!({"change": change, "paths": p(paths)?})),
        Cmd::Locks => ("locks", json!({})),
        Cmd::Shelve { message, paths } => ("shelve", json!({"message": message, "paths": p(paths)?})),
        Cmd::Shelves => ("shelves", json!({})),
        Cmd::Unshelve { id } => ("unshelve", json!({"id": id})),
        Cmd::ShelfDelete { id } => ("shelf_delete", json!({"id": id})),
        Cmd::Trash => ("trash", json!({})),
        Cmd::Restore { id, paths } => ("restore", json!({"id": id, "paths": p(paths)?})),
        Cmd::Rules { add, remove, engine } => ("rules", json!({"add": add, "remove": remove, "engine": engine_json(*engine)})),
        Cmd::Projects { server } => ("projects", json!({"server": server.server})),
        Cmd::Create { folder, name, engine, server } => {
            ("create", json!({"dir": folder, "name": name, "engine": engine_json(*engine), "server": server.server}))
        }
        Cmd::Clone { project, folder, server } => ("clone", json!({"project": project, "dir": folder, "server": server.server})),
        // Passwords are added by `dispatch_asking`.
        Cmd::Join { link, name, no_remember, .. } => ("join", json!({"link": link, "name": name, "remember": !no_remember})),
        Cmd::Login { link, server, user, no_remember, .. } => {
            ("login", json!({"link": link, "server": server, "user": user, "remember": !no_remember}))
        }
        Cmd::Logout { server, forget } => ("logout", json!({"server": server.server, "forget": forget})),
        Cmd::Account { server } => ("account", json!({"server": server.server})),
        Cmd::Password { cmd: None, server, .. } => ("set_password", json!({"server": server.server})),
        Cmd::Devices { end: Some(id), server, .. } => ("session_end", json!({"id": id, "server": server.server})),
        Cmd::Devices { all, server, .. } => ("sessions", json!({"all": all, "server": server.server})),
        Cmd::Role { name, role, server } => {
            ("set_role", json!({"name": name, "role": format!("{role:?}").to_lowercase(), "server": server.server}))
        }
        Cmd::ServerLink { server } => ("server_link", json!({"server": server.server})),
        Cmd::Invite { name, role, days, reset, server } => (
            "invite",
            json!({"name": name, "role": format!("{role:?}").to_lowercase(), "days": days, "reset": reset, "server": server.server}),
        ),
        Cmd::Users { server } => ("users", json!({"server": server.server})),
        Cmd::Revoke { name, server } => ("revoke", json!({"name": name, "server": server.server})),
        Cmd::Backup { stop_daily: true, data, .. } => ("backup", json!({"daily": false, "data": data})),
        Cmd::Backup { to, daily, data, .. } => ("backup", json!({"to": to, "daily": daily.then_some(true), "data": data})),
        // The webhook is added by `dispatch_asking`.
        Cmd::Discord { data, cmd: Some(DiscordCmd::Connect { lang, .. }) } => ("discord", json!({"lang": lang, "data": data})),
        Cmd::Discord { data, cmd: Some(DiscordCmd::Test) } => ("discord", json!({"test": true, "data": data})),
        Cmd::Discord { data, cmd: Some(DiscordCmd::Off) } => ("discord", json!({"off": true, "data": data})),
        Cmd::Discord { data, cmd: None } => ("discord", json!({"data": data})),
        Cmd::Verify { data } => ("verify", json!({"data": data})),
        Cmd::Gc { data } => ("gc", json!({"data": data})),
        Cmd::Doctor => ("doctor", json!({})),
        Cmd::Ai { cmd: AiCmd::Setup { folder } } => ("ai_setup", json!({"dir": folder})),
        Cmd::Plugin { cmd: PluginCmd::Install { engine } } => ("plugin_install", json!({"engine": engine_json(*engine)})),
        Cmd::Password { cmd: Some(_), .. }
        | Cmd::Host(_)
        | Cmd::Service { .. }
        | Cmd::Mcp
        | Cmd::Setup { .. }
        | Cmd::Update { .. }
        | Cmd::Ui { .. } => {
            return Err(AmbarError::internal("not an op"));
        }
    })
}

// ───────────────────────────── running ─────────────────────────────

pub fn cwd(cli: &Cli) -> PathBuf {
    let here = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    match &cli.dir {
        Some(d) if d.is_absolute() => d.clone(),
        Some(d) => here.join(d),
        None => here,
    }
}

/// Runs a parsed command line and returns the exit code.
pub fn run(cli: Cli) -> i32 {
    let term = Term::stdout();
    let cwd = cwd(&cli);
    let cmd = cli.cmd.as_ref().expect("main handles the no-command case");
    match cmd {
        Cmd::Host(h) => {
            return match host(h, &cli, &term) {
                Ok(()) => 0,
                Err(e) => finish(&cli, &term, "host", Err(e)),
            };
        }
        Cmd::Service { cmd } => {
            let r = match cmd {
                ServiceCmd::Install { data } => crate::service::install(&data.clone().unwrap_or_else(crate::host::hosted_data_dir)),
                ServiceCmd::Uninstall => crate::service::uninstall(),
                ServiceCmd::Status => crate::service::status(),
            };
            return finish(&cli, &term, "service", r);
        }
        Cmd::Mcp => {
            return match crate::mcp::serve(cwd, cli.agent.clone()) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("ambar mcp: {e}");
                    1
                }
            };
        }
        Cmd::Password { cmd: Some(PasswordCmd::Reset { name, data, password_stdin }), .. } => {
            return finish(&cli, &term, "password_reset", password_reset(name, data.as_deref(), *password_stdin, &cwd));
        }
        Cmd::Setup { remove } => return finish(&cli, &term, "setup", crate::setup::run(*remove)),
        Cmd::Update { check } => return finish(&cli, &term, "update", crate::update::command(*check)),
        Cmd::Ui { port, no_browser } => {
            return finish(&cli, &term, "ui", crate::gui::run(*port, !no_browser, cli.agent.clone()).map(|_| Value::Null));
        }
        _ => {}
    }
    if std::env::var_os("AMBAR_LOG").is_some() {
        init_logging();
    }
    let r = to_op(cmd, &cwd).and_then(|(op, args)| {
        let mut ctx = OpCtx::new(cwd.clone(), cli.agent.clone());
        if !cli.json && crate::term::stderr_is_tty() {
            ctx.progress = std::sync::Arc::new(crate::term::StderrProgress::default());
        }
        let r = dispatch_asking(cmd, op, args, &ctx);
        crate::term::clear_progress_line();
        r.map(|v| (op, v))
    });
    match r {
        Ok((op, data)) => {
            let code = if ops::needs_attention(op, &data) { 3 } else { 0 };
            if cli.json {
                println!("{}", ops::envelope(&Ok(data)));
            } else {
                if matches!(cmd, Cmd::Discord { cmd: Some(DiscordCmd::Test), .. }) {
                    println!("The test message is in the channel.");
                }
                render(op, &data, &term, &cwd);
            }
            code
        }
        Err(e) => finish(&cli, &term, "", Err(e)),
    }
}

fn finish(cli: &Cli, term: &Term, op: &str, r: Result<Value>) -> i32 {
    match r {
        Ok(v) => {
            if cli.json {
                println!("{}", ops::envelope(&Ok(v)));
            } else if op == "service" {
                render_service(&v, term);
            } else if op == "setup" {
                render_setup(&v);
            } else if op == "update" {
                println!("{}", update_text(&v));
            } else if op == "password_reset" {
                println!("{} has a new password and was signed out everywhere.", v["name"].as_str().unwrap_or_default());
            }
            0
        }
        Err(e) => {
            if cli.json {
                println!("{}", ops::envelope(&Err(e)));
            } else {
                print_error(&e);
            }
            1
        }
    }
}

// ───────────────────────────── passwords ─────────────────────────────

/// Runs an op after asking for the passwords it needs, or reading them from standard input. They are
/// never arguments or environment variables, which other programs can see.
fn dispatch_asking(cmd: &Cmd, op: &'static str, mut args: Value, ctx: &OpCtx) -> Result<Value> {
    match cmd {
        Cmd::Join { password_stdin: true, .. } => args["password"] = json!(term::password_from_stdin()?),
        Cmd::Join { .. } => {
            // Asked without one, the server says whether to choose a password or to give the account's.
            match ops::dispatch(op, args.clone(), ctx) {
                Err(e) if e.code == Code::PasswordRequired && term::can_ask() => {
                    eprintln!("{}", e.message);
                    args["password"] = json!(term::ask_new_password("Password: ", |_| Ok(()))?);
                }
                Err(e) if e.code == Code::PasswordRequired => return Err(e.hint(term::NO_TERMINAL_HINT)),
                r => return r,
            }
        }
        Cmd::Login { link, server, user, password_stdin, .. } => {
            let known = match link {
                Some(_) => None,
                None => Some(ops::server_entry(ctx, server.as_deref())?),
            };
            let mut user = user.clone().or(known.map(|k| k.user));
            if user.is_none() && !password_stdin && term::can_ask() {
                user = Some(term::ask_line("User name: ")?);
            }
            let Some(user) = user.filter(|u| !u.trim().is_empty()) else {
                return Err(AmbarError::invalid("Say who signs in.").hint("ambar login <link> --user <name>"));
            };
            args["password"] =
                json!(if *password_stdin { term::password_from_stdin()? } else { term::ask_password(&format!("Password for {user}: "))? });
            args["user"] = json!(user);
        }
        Cmd::Password { server, password_stdin, .. } => {
            let account = ops::dispatch("account", json!({"server": server.server}), ctx)?;
            let has_one = account["user"]["password_set"] == true;
            if *password_stdin {
                if has_one {
                    args["current"] = json!(term::password_from_stdin()?);
                }
                args["new"] = json!(
                    term::password_from_stdin()
                        .map_err(|e| { if has_one { e.hint("Write two lines: the current password, then the new one.") } else { e } })?
                );
            } else {
                if has_one {
                    args["current"] = json!(term::ask_password("Current password: ")?);
                }
                let user = account["user"]["name"].as_str().unwrap_or_default().to_string();
                args["new"] = json!(term::ask_new_password("New password: ", |p| ambar_server::check_password(&user, p))?);
            }
        }
        Cmd::Discord { cmd: Some(DiscordCmd::Connect { webhook_stdin, .. }), data } => {
            // Nobody has to look for a webhook to learn that there is no server here.
            ops::dispatch(op, json!({"data": data}), ctx)?;
            args["webhook"] = json!(if *webhook_stdin { term::webhook_from_stdin()? } else { term::ask_webhook()? });
        }
        _ => {}
    }
    ops::dispatch(op, args, ctx)
}

/// `ambar password reset <name>`: opens the data directory itself, so it needs neither the old password nor
/// a running server.
fn password_reset(name: &str, data: Option<&Path>, from_stdin: bool, cwd: &Path) -> Result<Value> {
    let data = data.map(|d| cwd.join(d)).unwrap_or_else(crate::host::hosted_data_dir);
    // An empty password is refused after everything that is wrong with the directory.
    let new = if !ambar_server::Server::is_initialised(&data) {
        Secret(String::new())
    } else if from_stdin {
        term::password_from_stdin()?
    } else {
        term::ask_new_password(&format!("New password for {name}: "), |p| ambar_server::check_password(name, p))?
    };
    ambar_server::reset_password(&data, name, &new)?;
    Ok(json!({"name": name}))
}

pub fn print_error(e: &AmbarError) {
    let t = Term::stderr();
    eprintln!("{} {}", t.paint(Style::Red, "error:"), e.message);
    // One path whose reason is already in the message: do not say it twice.
    let repeated = e.paths.len() == 1 && e.message.contains(&e.paths[0].message);
    for p in e.paths.iter().take(if repeated { 0 } else { 20 }) {
        eprintln!("  {}  {}", p.path, t.paint(Style::Dim, &p.message));
    }
    if e.paths.len() > 20 {
        eprintln!("  … and {} more", e.paths.len() - 20);
    }
    if let Some(h) = &e.hint {
        eprintln!("{} {h}", t.paint(Style::Cyan, "hint:"));
    }
}

// ───────────────────────────── host ─────────────────────────────

fn host(h: &HostArgs, cli: &Cli, term: &Term) -> Result<()> {
    let mode = if h.public {
        Some(Mode::Public)
    } else if h.lan {
        Some(Mode::Lan)
    } else if h.private {
        Some(Mode::Default)
    } else {
        None
    };
    let mut opts = HostOptions {
        data: h.data.clone().map(|d| if d.is_absolute() { d } else { cwd(cli).join(d) }),
        name: h.name.clone(),
        user: h.user.clone(),
        port: h.port,
        mode,
        extra: (!h.address.is_empty()).then(|| h.address.clone()),
        password: None,
    };
    let data = opts.data.clone().unwrap_or_else(crate::host::hosted_data_dir);
    if h.password_stdin {
        opts.password = Some(term::password_from_stdin()?);
    } else if !ambar_server::Server::is_initialised(&data) && term::can_ask() {
        let user = opts.user.clone().or(crate::host::read_config(&data).map(|c| c.user)).unwrap_or_else(crate::host::user_name);
        eprintln!("This sets up a new server in {}. You are its admin, {user}.", data.display());
        eprintln!("Choose the password you sign in with, also on your other computers.");
        opts.password = Some(term::ask_new_password("Password: ", |p| ambar_server::check_password(&user, p))?);
    }
    init_logging();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let json_mode = cli.json;
    rt.block_on(async move {
        let host = tokio::task::spawn_blocking(move || Host::prepare(opts)).await.map_err(AmbarError::internal)??;
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let runner = host.clone();
        let quiet = json_mode;
        let mut task = tokio::spawn(runner.run(
            async {
                let _ = rx.await;
            },
            move |addrs: &[String]| {
                if !quiet {
                    let a = if addrs.is_empty() { "nobody outside this computer".to_string() } else { addrs.join(", ") };
                    eprintln!("Reachable now at: {a}");
                }
            },
        ));
        let h2 = host.clone();
        let joined = tokio::select! {
            j = tokio::task::spawn_blocking(move || h2.join_self()) => j.map_err(AmbarError::internal)?,
            r = &mut task => return r.map_err(AmbarError::internal).and_then(|r| r),
        };
        let joined = match joined {
            Ok(j) => j,
            Err(e) => {
                eprintln!("Could not connect this computer to its own server: {}", e.message);
                None
            }
        };
        let summary = host.summary(joined);
        if json_mode {
            println!("{}", ops::envelope(&Ok(serde_json::to_value(&summary)?)));
        } else {
            render_host(&summary, term);
        }
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                if !json_mode {
                    eprintln!("Stopping…");
                }
                let _ = tx.send(());
                task.await.map_err(AmbarError::internal)?
            }
            r = &mut task => r.map_err(AmbarError::internal)?,
        }
    })
}

fn init_logging() {
    let level = match std::env::var("AMBAR_LOG").as_deref() {
        Ok("debug") => tracing::Level::DEBUG,
        Ok("info") => tracing::Level::INFO,
        Ok("trace") => tracing::Level::TRACE,
        _ => tracing::Level::WARN,
    };
    let _ = tracing_subscriber::fmt().with_max_level(level).with_writer(std::io::stderr).with_target(false).try_init();
}

fn render_host(s: &HostSummary, t: &Term) {
    let b = |x: &str| t.paint(Style::Bold, x);
    println!("{} {}", t.paint(Style::Green, "Ambar server"), b(&format!("\"{}\" is running.", s.name)));
    let listen: Vec<String> = s.listen.iter().map(|a| a.to_string()).collect();
    let rows = [
        ("Data", s.data.display().to_string()),
        ("Listening", listen.join(", ")),
        (
            "Friends",
            if s.addresses.is_empty() {
                "nobody outside this computer yet".into()
            } else {
                format!("{} (port {})", s.addresses.join(", "), s.port)
            },
        ),
        (
            "You",
            match &s.joined {
                Some(j) => format!("joined as {} ({:?})", j.user, j.role).to_lowercase(),
                None => format!("admin user {}", s.user),
            },
        ),
    ];
    for (k, v) in rows {
        println!("  {:<10} {v}", t.paint(Style::Dim, k));
    }
    if s.mode == Mode::Public {
        println!();
        println!(
            "{} --public listens on every network interface. Anyone who can reach this port can try to connect;\n  \
             only invited users get in, and traffic is encrypted with the pinned certificate, but Tailscale keeps\n  \
             the port closed to the internet entirely. Recommended: install Tailscale and run `ambar host --private`.",
            t.paint(Style::Yellow, "warning:")
        );
        if !s
            .addresses
            .iter()
            .any(|a| !crate::net::is_tailscale_address(a) && a.parse::<std::net::Ipv4Addr>().map(|ip| !ip.is_private()).unwrap_or(true))
        {
            println!("  Invites only contain local addresses: add your public address with --address <ip-or-name>.");
        }
    } else if !s.tailscale.running {
        println!();
        let why = if s.tailscale.installed {
            "Tailscale is installed but not connected: log in to it and friends can reach you (picked up automatically)."
        } else {
            "To work with friends over the internet, install Tailscale (https://tailscale.com/download); it is picked up automatically."
        };
        println!("{} {why}", t.paint(Style::Yellow, "note:"));
        if s.mode == Mode::Default {
            println!("  Same house or office? Restart with `ambar host --lan`.");
        }
    }
    println!();
    println!("{}", b("Next:"));
    println!("  Create a project:  cd <your game folder> && ambar create");
    println!("  Invite a friend:   ambar invite <name>");
    println!("  Start at login:    ambar service install");
    println!("{}", t.paint(Style::Dim, "Press Ctrl-C to stop."));
}

fn render_service(v: &Value, t: &Term) {
    let file = v["file"].as_str().unwrap_or_default();
    if v["installed"] == true {
        println!("{} `ambar host` starts when you log in ({file}).", t.paint(Style::Green, "Installed:"));
    } else if v["removed"] == true {
        println!("Removed: `ambar host` no longer starts at login.");
    } else {
        println!("Not installed. Run `ambar service install` to start the server at login.");
    }
}

// ───────────────────────────── human output ─────────────────────────────

fn render_setup(v: &Value) {
    if v["installed"] == true {
        println!("Installed: {}", v["path"].as_str().unwrap_or_default());
        println!("Open Ambar from the Start menu, or type `ambar` in a new terminal.");
    } else {
        println!("Ambar is no longer installed. Servers, projects and settings were kept.");
    }
}

fn update_text(v: &Value) -> String {
    let latest = v["latest"].as_str().unwrap_or(env!("CARGO_PKG_VERSION"));
    if let Some(new) = v["installed"].as_str() {
        format!("Ambar {new} is installed. Restart Ambar to use it.")
    } else if v["available"] == true {
        format!("Ambar {latest} is available: run `ambar update`.")
    } else {
        format!("Ambar {latest} is the latest version.")
    }
}

fn de<T: DeserializeOwned>(v: &Value) -> Option<T> {
    serde_json::from_value(v.clone()).ok()
}

pub fn bytes(n: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut f = n as f64;
    let mut i = 0;
    while f >= 1024.0 && i < U.len() - 1 {
        f /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{n} B") } else { format!("{f:.1} {}", U[i]) }
}

pub fn ago(t: i64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    // Timestamps may be seconds or milliseconds.
    let t = if t > 100_000_000_000 { t / 1000 } else { t };
    let d = (now - t).max(0);
    match d {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", d / 60),
        3600..86400 => format!("{} h ago", d / 3600),
        _ => format!("{} days ago", d / 86400),
    }
}

fn state_mark(s: FileState) -> (&'static str, Style) {
    match s {
        FileState::Added => ("added", Style::Green),
        FileState::Modified => ("modified", Style::Yellow),
        FileState::Deleted => ("deleted", Style::Red),
        FileState::Moved => ("moved", Style::Cyan),
        FileState::Conflict => ("CONFLICT", Style::Red),
        FileState::Unchanged => ("unchanged", Style::Dim),
        FileState::Ignored => ("ignored", Style::Dim),
        FileState::Missing => ("missing", Style::Dim),
    }
}

fn warning_text(w: Warning) -> &'static str {
    match w {
        Warning::NotCheckedOut => "not checked out: run `ambar edit` before someone else takes it",
        Warning::LockedByOther => "locked by someone else: cannot be submitted",
        Warning::Outdated => "newer on the server",
        Warning::MetaMismatch => "asset and .meta not changed together",
    }
}

fn list<T>(items: &[T], max: usize, mut f: impl FnMut(&T)) {
    for i in items.iter().take(max) {
        f(i);
    }
    if items.len() > max {
        println!("  … and {} more (use --json for all)", items.len() - max);
    }
}

fn problems(t: &Term, title: &str, ps: &[PathProblem]) {
    if ps.is_empty() {
        return;
    }
    println!("{}", t.paint(Style::Yellow, title));
    let w = ps.iter().take(50).map(|p| p.path.chars().count()).max().unwrap_or(0);
    list(ps, 50, |p| println!("  {:<w$}  {}", p.path, t.paint(Style::Dim, &p.message)));
}

fn render(op: &str, v: &Value, t: &Term, cwd: &Path) {
    let b = |x: &str| t.paint(Style::Bold, x);
    match op {
        "status" => {
            let Some(s) = de::<StatusReport>(v) else { return fallback(v) };
            let p = &s.workspace.project;
            let behind = s.head.saturating_sub(s.synced_to);
            println!(
                "{} {}  ·  change {}{}  ·  {}{}",
                b(&p.name),
                t.paint(Style::Dim, &format!("({})", s.workspace.root)),
                s.synced_to,
                if behind > 0 { format!(" of {}", s.head) } else { String::new() },
                s.workspace.user,
                if s.online { String::new() } else { t.paint(Style::Yellow, "  ·  offline") }
            );
            if s.changes.is_empty() && s.checked_out.is_empty() {
                println!("No local changes.");
            }
            if !s.changes.is_empty() {
                println!("{}", b(&format!("Changes ({})", s.changes.len())));
                list(&s.changes, 100, |f| {
                    let (m, st) = state_mark(f.state);
                    let mut extra = Vec::new();
                    if let Some(from) = &f.moved_from {
                        extra.push(format!("from {from}"));
                    }
                    if let Some(l) = f.lock.as_ref().filter(|l| l.mine) {
                        let _ = l;
                        extra.push("checked out".into());
                    }
                    for w in &f.warnings {
                        extra.push(warning_text(*w).into());
                    }
                    let extra = if extra.is_empty() { String::new() } else { format!("  {}", t.paint(Style::Dim, &extra.join("; "))) };
                    println!("  {}  {}{extra}", t.paint(st, &format!("{m:<9}")), f.path);
                });
            }
            if !s.checked_out.is_empty() {
                println!("{}", b(&format!("Checked out, unchanged ({})", s.checked_out.len())));
                list(&s.checked_out, 50, |f| println!("  {}", f.path));
            }
            if !s.others.is_empty() {
                println!("{}", b(&format!("Locked by others ({})", s.others.len())));
                list(&s.others, 20, |l| println!("  {}  {}", l.path, t.paint(Style::Dim, &lock_owner(l))));
            }
            if s.incoming_total > 0 {
                println!("{}", b(&format!("Incoming ({} files)", s.incoming_total)));
                list(&s.incoming, 10, |f| {
                    println!("  {}{}", f.path, if f.deleted { t.paint(Style::Dim, "  deleted") } else { String::new() })
                });
            }
            for n in &s.notes {
                println!("{} {n}", t.paint(Style::Cyan, "note:"));
            }
            println!();
            if s.conflicts > 0 {
                next(t, "Resolve conflicts: ambar resolve <path> --using mine|theirs|merged");
            } else if s.incoming_total > 0 {
                next(t, "Get the new changes: ambar sync");
            } else if !s.changes.is_empty() {
                next(t, "Share your changes: ambar submit -m \"what you did\"");
            }
        }
        "file_info" => {
            let Some(fs) = de::<Vec<FileInfo>>(v) else { return fallback(v) };
            for f in fs {
                let (m, st) = state_mark(f.state);
                println!("{}  {}", b(&f.path), t.paint(st, m));
                let rev = if f.head_rev > f.have_rev {
                    format!("have {} · head {}", f.have_rev, f.head_rev)
                } else {
                    format!("revision {}", f.have_rev)
                };
                println!(
                    "  {rev} · {} · {}{}",
                    bytes(f.size),
                    if f.lockable { "needs checkout" } else { "free to edit" },
                    if f.writable { " · writable" } else { " · read-only" }
                );
                if let Some(l) = &f.lock {
                    println!("  locked by {}{}", if l.mine { "you".into() } else { l.user.clone() }, agent_suffix(&l.agent));
                }
                for w in &f.warnings {
                    println!("  {}", t.paint(Style::Yellow, warning_text(*w)));
                }
            }
        }
        "files" => {
            let total = v["total"].as_u64().unwrap_or(0);
            let Some(fs) = de::<Vec<FileInfo>>(&v["files"]) else { return fallback(v) };
            let w = fs.iter().map(|f| f.path.chars().count()).max().unwrap_or(0);
            for f in &fs {
                let mut extra = Vec::new();
                if f.state != FileState::Unchanged {
                    extra.push(state_mark(f.state).0.to_string());
                }
                if let Some(l) = &f.lock {
                    extra.push(if l.mine { "checked out".into() } else { format!("locked by {}{}", l.user, agent_suffix(&l.agent)) });
                }
                println!("  {:<w$}  {:>9}  {}", f.path, bytes(f.size), t.paint(Style::Dim, &extra.join(", ")));
            }
            if total > fs.len() as u64 {
                println!("{} of {total} files; more with --offset or a filter.", fs.len());
            } else if fs.is_empty() {
                println!("No files match.");
            }
        }
        "edit" | "unlock" => {
            let Some(r) = de::<EditReport>(v) else { return fallback(v) };
            let verb = if op == "edit" { "Checked out" } else { "Unlocked" };
            if !r.done.is_empty() {
                println!("{} {} file{}:", t.paint(Style::Green, verb), r.done.len(), plural(r.done.len()));
                list(&r.done, 30, |p| println!("  {p}"));
            }
            if !r.synced.is_empty() {
                println!("Updated to the latest revision first: {}", r.synced.len());
            }
            problems(t, "Not possible:", &r.denied);
            if op == "edit" && !r.done.is_empty() {
                next(t, "Edit them, then: ambar submit -m \"what you did\"");
            }
        }
        "sync" | "clone" => {
            let Some(r) = de::<SyncReport>(v) else { return fallback(v) };
            if op == "clone" {
                let root = v["root"].as_str().unwrap_or_default();
                println!("{} into {root}", t.paint(Style::Green, "Cloned"));
            }
            if r.updated == 0 && r.deleted == 0 && r.merged.is_empty() && r.conflicts.is_empty() {
                println!("Up to date at change {}.", r.synced_to);
            } else {
                println!(
                    "{} to change {}: {} updated, {} deleted · downloaded {}{}",
                    t.paint(Style::Green, "Synced"),
                    r.synced_to,
                    r.updated,
                    r.deleted,
                    bytes(r.downloaded_bytes),
                    if r.reused_bytes > 0 { format!(", reused {}", bytes(r.reused_bytes)) } else { String::new() }
                );
            }
            if !r.merged.is_empty() {
                println!("Merged with your edits: {}", r.merged.len());
                list(&r.merged, 20, |p| println!("  {p}"));
            }
            if !r.conflicts.is_empty() {
                println!("{}", t.paint(Style::Red, &format!("Conflicts ({}):", r.conflicts.len())));
                list(&r.conflicts, 50, |p| println!("  {p}"));
            }
            problems(t, "Skipped (in use? retried on the next sync):", &r.skipped);
            if !r.conflicts.is_empty() {
                next(t, "Resolve: ambar resolve <path> --using mine|theirs|merged");
            } else if op == "clone" {
                let root = v["root"].as_str().unwrap_or_default();
                let rel = Path::new(root).strip_prefix(cwd).map(|p| p.display().to_string()).unwrap_or(root.into());
                next(t, &format!("cd \"{rel}\", then `ambar edit <file>` before changing an asset"));
            }
        }
        "submit" => {
            let Some(r) = de::<SubmitReport>(v) else { return fallback(v) };
            println!(
                "{} change {} · {} file{} · uploaded {} of {}",
                t.paint(Style::Green, "Submitted"),
                r.change,
                r.files,
                plural(r.files as usize),
                bytes(r.uploaded_bytes),
                bytes(r.total_bytes)
            );
        }
        "revert" | "resolve" | "rollback" | "unshelve" | "restore" => {
            let Some(r) = de::<RevertReport>(v) else { return fallback(v) };
            let verb = match op {
                "revert" => "Reverted",
                "resolve" => "Resolved",
                "rollback" => "Rolled back",
                "unshelve" => "Unshelved",
                _ => "Restored",
            };
            println!("{} {} file{}.", t.paint(Style::Green, verb), r.done.len(), plural(r.done.len()));
            list(&r.done, 30, |p| println!("  {p}"));
            problems(t, "Skipped:", &r.skipped);
            if let Some(id) = &r.trash {
                println!("{}", t.paint(Style::Dim, &format!("Previous contents kept in the trash: ambar restore {id}")));
            }
            if op == "rollback" {
                next(t, "Review with `ambar status`, then submit: ambar submit -m \"Roll back to …\"");
            }
        }
        "diff" => {
            let Some(r) = de::<DiffReport>(v) else { return fallback(v) };
            if r.files.is_empty() {
                println!("No differences.");
            }
            for f in r.files {
                if f.binary || f.text.is_empty() {
                    let (m, _) = state_mark(f.state);
                    println!("{} {}: {} → {}", b(&f.path), m, bytes(f.old_size), bytes(f.new_size));
                } else {
                    for line in f.text.lines() {
                        let st = if line.starts_with("+++") || line.starts_with("---") {
                            Style::Bold
                        } else if line.starts_with('+') {
                            Style::Green
                        } else if line.starts_with('-') {
                            Style::Red
                        } else if line.starts_with("@@") {
                            Style::Cyan
                        } else {
                            Style::None
                        };
                        println!("{}", t.paint(st, line));
                    }
                }
            }
        }
        "history" => {
            let Some(cs) = de::<Vec<ChangeInfo>>(v) else { return fallback(v) };
            if cs.is_empty() {
                println!("No changes yet.");
            }
            let w = cs.iter().map(|c| c.user.len() + agent_suffix(&c.agent).len()).max().unwrap_or(0);
            for c in cs {
                let who = format!("{}{}", c.user, agent_suffix(&c.agent));
                println!(
                    "{}  {:<w$}  {:>13}  {:>5} files  {}",
                    t.paint(Style::Yellow, &format!("{:>5}", c.change)),
                    who,
                    ago(c.time),
                    c.files,
                    c.message.lines().next().unwrap_or_default()
                );
            }
        }
        "show" => {
            let Some(d) = de::<ChangeDetail>(v) else { return fallback(v) };
            println!(
                "{} by {}{} · {}",
                b(&format!("Change {}", d.info.change)),
                d.info.user,
                agent_suffix(&d.info.agent),
                ago(d.info.time)
            );
            println!("  {}", d.info.message);
            list(&d.changed, 200, |f| {
                let op = match f.op {
                    FileOp::Add => t.paint(Style::Green, "add   "),
                    FileOp::Edit => t.paint(Style::Yellow, "edit  "),
                    FileOp::Delete => t.paint(Style::Red, "delete"),
                };
                let from = f.moved_from.as_ref().map(|m| format!("  (from {m})")).unwrap_or_default();
                println!("  {op}  {}{from}  {}", f.path, t.paint(Style::Dim, &bytes(f.size)));
            });
        }
        "export" => println!("Wrote {} ({}).", v["out"].as_str().unwrap_or_default(), bytes(v["size"].as_u64().unwrap_or(0))),
        "locks" => {
            let Some(ls) = de::<Vec<LockInfo>>(v) else { return fallback(v) };
            if ls.is_empty() {
                println!("Nobody has anything checked out.");
            }
            let w = ls.iter().take(200).map(|l| l.path.chars().count()).max().unwrap_or(0);
            list(&ls, 200, |l| println!("  {:<w$}  {}", l.path, t.paint(Style::Dim, &lock_owner(l))));
        }
        "shelve" => {
            let Some(s) = de::<ShelfInfo>(v) else { return fallback(v) };
            println!("{} {} file{} as shelf {}.", t.paint(Style::Green, "Shelved"), s.files, plural(s.files as usize), s.id);
            next(t, &format!("Bring it back anywhere with: ambar unshelve {}", s.id));
        }
        "shelves" => {
            let Some(ss) = de::<Vec<ShelfInfo>>(v) else { return fallback(v) };
            if ss.is_empty() {
                println!("No shelves.");
            }
            for s in ss {
                println!("{:>5}  {}{}  {:>13}  {:>4} files  {}", s.id, s.user, agent_suffix(&s.agent), ago(s.time), s.files, s.message);
            }
        }
        "trash" => {
            let Some(es) = de::<Vec<TrashEntry>>(v) else { return fallback(v) };
            if es.is_empty() {
                println!("The trash is empty.");
            }
            for e in &es {
                println!("{}  {:<8}  {:>13}  {:>4} files  {}", e.id, e.op, ago(e.time), e.files.len(), bytes(e.size));
            }
            if !es.is_empty() {
                next(t, "Restore with: ambar restore <id> [paths]");
            }
        }
        "rules" => {
            let Some(p) = de::<ProjectInfo>(v) else { return fallback(v) };
            println!("Files that need a checkout in {}:", b(&p.name));
            println!("  {}", p.lock_patterns.join(" "));
        }
        "projects" => {
            let Some(ps) = de::<Vec<ProjectInfo>>(v) else { return fallback(v) };
            if ps.is_empty() {
                println!("No projects yet.");
                next(t, "Create one in your game folder: ambar create");
            }
            let w = ps.iter().map(|p| p.name.chars().count()).max().unwrap_or(0);
            for p in &ps {
                println!(
                    "  {:<w$}  {:<7}  change {:<6}  {} files, {}",
                    p.name,
                    format!("{:?}", p.engine).to_lowercase(),
                    p.head,
                    p.files,
                    bytes(p.size)
                );
            }
            if !ps.is_empty() {
                next(t, "Get one: ambar clone <project>");
            }
        }
        "create" => {
            let Some(w) = de::<WorkspaceInfo>(v) else { return fallback(v) };
            println!(
                "{} project {} ({}) on {} for {}.",
                t.paint(Style::Green, "Created"),
                b(&w.project.name),
                format!("{:?}", w.project.engine).to_lowercase(),
                w.server,
                w.root
            );
            next(t, "Check `ambar status`, then upload everything: ambar submit -m \"First import\"");
        }
        "join" => {
            let Some(s) = de::<ServerEntry>(v) else { return fallback(v) };
            println!(
                "{} server {} as {} ({}).",
                t.paint(Style::Green, "Joined"),
                b(&s.name),
                s.user,
                format!("{:?}", s.role).to_lowercase()
            );
            next(t, "See the projects: ambar projects, then: ambar clone <project>");
        }
        "login" => {
            let Some(s) = de::<ServerEntry>(v) else { return fallback(v) };
            let role = format!("{:?}", s.role).to_lowercase();
            println!("{} to {} as {} ({role}).", t.paint(Style::Green, "Signed in"), b(&s.name), s.user);
        }
        "logout" | "session_end" => {
            println!("Signed out.");
            if let Some(n) = v["note"].as_str() {
                println!("{} {n}", t.paint(Style::Cyan, "note:"));
            }
        }
        "account" => {
            let (Some(s), Some(u)) = (de::<ServerEntry>(&v["server"]), de::<UserInfo>(&v["user"])) else { return fallback(v) };
            println!("{} on {} ({})", b(&u.name), s.name, format!("{:?}", u.role).to_lowercase());
            if !u.password_set {
                println!("{} no password yet: choose one with `ambar password`.", t.paint(Style::Yellow, "note:"));
            }
        }
        "set_password" => println!("Password changed. Your other computers have to sign in again."),
        "set_role" => {
            let Some(u) = de::<UserInfo>(v) else { return fallback(v) };
            println!("{} is now {}.", u.name, format!("{:?}", u.role).to_lowercase());
        }
        "sessions" => {
            let Some(ss) = de::<Vec<SessionInfo>>(v) else { return fallback(v) };
            let w = ss.iter().map(|s| s.device.chars().count()).max().unwrap_or(0);
            let wu = ss.iter().map(|s| s.user.chars().count()).max().unwrap_or(0);
            for s in &ss {
                println!(
                    "  {}  {:<wu$}  {:<w$}  used {}, until {}{}",
                    s.id,
                    s.user,
                    s.device,
                    ago(s.last_seen),
                    date(s.expires),
                    if s.current { t.paint(Style::Green, "  this computer") } else { String::new() }
                );
            }
            next(t, "Sign one out: ambar devices --end <id>");
        }
        "server_link" => {
            println!("{}", v["link"].as_str().unwrap_or_default());
            eprintln!();
            eprintln!("On the other computer: ambar login <link>, then your user name and password.");
        }
        "invite" => render_invite(v, t),
        "users" => {
            let Some(us) = de::<Vec<UserInfo>>(v) else { return fallback(v) };
            let w = us.iter().map(|u| u.name.chars().count()).max().unwrap_or(0);
            for u in us {
                println!(
                    "  {:<w$}  {:<6}  {}{}",
                    u.name,
                    format!("{:?}", u.role).to_lowercase(),
                    u.last_seen.map(|s| format!("seen {}", ago(s))).unwrap_or_else(|| "never seen".into()),
                    if u.disabled {
                        t.paint(Style::Red, "  revoked")
                    } else if !u.password_set {
                        t.paint(Style::Dim, "  no password yet")
                    } else {
                        String::new()
                    }
                );
            }
        }
        "revoke" => println!("Access revoked."),
        "backup" if v.get("chunks").is_none() => println!("There are no daily backups any more. The last one stays where it is."),
        "backup" | "verify" | "gc" => {
            let Some(r) = de::<MaintenanceReport>(v) else { return fallback(v) };
            let what = match op {
                "backup" => format!("Backed up: {} new chunks copied", r.copied),
                "verify" => format!("Verified {} chunks ({})", r.chunks, bytes(r.bytes)),
                _ => format!("Removed {} unused chunks", r.removed),
            };
            println!("{what}.");
            if !r.problems.is_empty() {
                println!("{}", t.paint(Style::Red, &format!("{} problems:", r.problems.len())));
                list(&r.problems, 50, |p| println!("  {p}"));
            }
            if let Some(to) = v["daily"]["to"].as_str() {
                println!("From now on there is one every day in {to}, while the server runs.");
                if v["daily"]["same_disk"] == true {
                    println!("{} the server is on the same disk. If that breaks, both are gone.", t.paint(Style::Yellow, "note:"));
                }
            }
        }
        "discord" => {
            if v["on"] != true {
                println!("Discord is not connected.");
                next(t, "Announce every submit in a channel: ambar discord connect");
                return;
            }
            let lang = if v["lang"] == "tr" { "Turkish" } else { "English" };
            println!("Every submit is announced in your Discord channel, in {lang}.");
            if let Some(e) = de::<AmbarError>(&v["error"]) {
                println!("{} the last message was not posted: {}", t.paint(Style::Yellow, "problem:"), e.message);
                if let Some(h) = e.hint {
                    println!("{} {h}", t.paint(Style::Cyan, "hint:"));
                }
            }
        }
        "doctor" => {
            let Some(r) = de::<DoctorReport>(v) else { return fallback(v) };
            for c in r.checks {
                let (m, st) = match c.level {
                    CheckLevel::Ok => ("ok  ", Style::Green),
                    CheckLevel::Warn => ("warn", Style::Yellow),
                    CheckLevel::Fail => ("FAIL", Style::Red),
                };
                println!("{}  {}: {}", t.paint(st, m), b(&c.title), c.detail);
                if let Some(f) = c.fix {
                    println!("      {} {f}", t.paint(Style::Cyan, "fix:"));
                }
            }
        }
        "ai_setup" => {
            let w = v["written"].as_array().cloned().unwrap_or_default();
            if w.is_empty() {
                println!("Already set up; nothing to change.");
            } else {
                println!("{} AI agents will use Ambar here. Updated:", t.paint(Style::Green, "Done."));
                for p in w {
                    println!("  {}", p.as_str().unwrap_or_default());
                }
                next(t, "Restart your AI tool so it loads the Ambar MCP server.");
            }
        }
        "plugin_install" => {
            let n = v["written"].as_array().map(Vec::len).unwrap_or(0);
            println!("{} plugin: {n} file{} written.", t.paint(Style::Green, "Installed the"), plural(n));
            if let Some(s) = v["next"].as_str() {
                next(t, s);
            }
        }
        "shelf_delete" => println!("Shelf deleted."),
        _ => fallback(v),
    }
}

fn render_invite(v: &Value, t: &Term) {
    let Some(r) = de::<InviteReply>(v) else { return fallback(v) };
    // The link alone on stdout, so `ambar invite x > link.txt` or a pipe gets exactly it.
    println!("{}", r.link);
    let e = Term::stderr();
    let _ = t;
    eprintln!();
    eprintln!("Send this link to your friend privately (it works once, until {}).", date(r.expires));
    eprintln!("They:");
    eprintln!("  1. install Ambar");
    eprintln!("  2. ambar join <link>, and choose a password");
    eprintln!("  3. ambar clone <project>   (or open Ambar and paste the link)");
    if r.addresses.is_empty() {
        eprintln!(
            "{} Nobody outside this computer can reach the server yet. Install Tailscale (recommended), or restart the host with --lan.",
            e.paint(Style::Yellow, "note:")
        );
    } else if r.addresses.iter().any(|a| crate::net::is_tailscale_address(a)) {
        eprintln!(
            "{} Share this computer with your friend in Tailscale: https://login.tailscale.com/admin/machines → … → Share…\n      They accept the share and get access to this one machine only.",
            e.paint(Style::Cyan, "tailscale:")
        );
    } else {
        eprintln!(
            "{} This invite has no Tailscale address, so it only works on your network (or with port forwarding).\n      For friends elsewhere, install Tailscale on both computers: https://tailscale.com/download",
            e.paint(Style::Yellow, "note:")
        );
    }
}

fn date(t: i64) -> String {
    let t = if t > 100_000_000_000 { t / 1000 } else { t };
    // Civil date from days since 1970 (Howard Hinnant's algorithm), UTC.
    let z = t.div_euclid(86400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y}-{m:02}-{d:02}")
}

fn lock_owner(l: &LockInfo) -> String {
    let mut s = format!("{}{}", l.user, agent_suffix(&l.agent));
    if !l.device.is_empty() {
        s.push_str(&format!(" on {}", l.device));
    }
    s.push_str(&format!(", {}", ago(l.since)));
    s
}

fn agent_suffix(a: &Option<String>) -> String {
    a.as_ref().map(|a| format!(" via {a}")).unwrap_or_default()
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn next(t: &Term, s: &str) {
    println!("{} {s}", t.paint(Style::Cyan, "next:"));
}

fn fallback(v: &Value) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn clap_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn aliases_and_ops() {
        let cwd = std::env::temp_dir();
        for (args, op) in [
            (vec!["ambar", "checkout", "a"], "edit"),
            (vec!["ambar", "get"], "sync"),
            (vec!["ambar", "pull"], "sync"),
            (vec!["ambar", "commit", "-m", "x"], "submit"),
            (vec!["ambar", "log"], "history"),
            (vec!["ambar", "info", "a"], "file_info"),
            (vec!["ambar", "files", "Hero"], "files"),
            (vec!["ambar", "ai", "setup"], "ai_setup"),
            (vec!["ambar", "plugin", "install"], "plugin_install"),
            (vec!["ambar", "shelf-delete", "3"], "shelf_delete"),
            (vec!["ambar", "clone", "Game", "here"], "clone"),
            (vec!["ambar", "-C", "x", "create", "y"], "create"),
            (vec!["ambar", "ai", "setup", "z"], "ai_setup"),
            (vec!["ambar", "login"], "login"),
            (vec!["ambar", "login", "ambar://server/x", "--user", "u", "--no-remember"], "login"),
            (vec!["ambar", "logout"], "logout"),
            (vec!["ambar", "logout", "--forget", "--server", "s"], "logout"),
            (vec!["ambar", "account"], "account"),
            (vec!["ambar", "password", "--password-stdin"], "set_password"),
            (vec!["ambar", "devices", "--all"], "sessions"),
            (vec!["ambar", "devices", "--end", "abc"], "session_end"),
            (vec!["ambar", "role", "x", "viewer"], "set_role"),
            (vec!["ambar", "server-link"], "server_link"),
            (vec!["ambar", "invite", "x", "--reset"], "invite"),
            (vec!["ambar", "backup", "--to", "d", "--daily"], "backup"),
            (vec!["ambar", "discord"], "discord"),
            (vec!["ambar", "discord", "connect", "--lang", "tr", "--webhook-stdin", "--data", "d"], "discord"),
            (vec!["ambar", "discord", "--data", "d", "off"], "discord"),
        ] {
            let cli = Cli::try_parse_from(&args).unwrap();
            assert_eq!(to_op(cli.cmd.as_ref().unwrap(), &cwd).unwrap().0, op, "{args:?}");
        }
        let cli = Cli::try_parse_from(["ambar", "--json", "-C", "x", "status", "--agent", "bot"]).unwrap();
        assert!(cli.json && cli.agent.as_deref() == Some("bot"));
        assert!(Cli::try_parse_from(["ambar", "host", "--lan", "--public"]).is_err());
        // There is no way to put a password or a webhook on the command line.
        for args in [
            vec!["ambar", "login", "l", "p"],
            vec!["ambar", "login", "--password", "p"],
            vec!["ambar", "password", "p"],
            vec!["ambar", "discord", "connect", "w"],
            vec!["ambar", "discord", "connect", "--webhook", "w"],
            vec!["ambar", "backup"],
            vec!["ambar", "backup", "--daily"],
            vec!["ambar", "backup", "--to", "d", "--stop-daily"],
        ] {
            assert!(Cli::try_parse_from(&args).is_err(), "{args:?}");
        }
        let args = |words: &[&str]| to_op(Cli::try_parse_from(words).unwrap().cmd.as_ref().unwrap(), &cwd).unwrap().1;
        assert_eq!(args(&["ambar", "backup", "--to", "d"]), json!({"to": "d", "daily": null, "data": null}));
        assert_eq!(args(&["ambar", "backup", "--stop-daily"]), json!({"daily": false, "data": null}));
        assert_eq!(args(&["ambar", "discord", "test", "--data", "d"]), json!({"test": true, "data": "d"}));
        assert!(Cli::try_parse_from(["ambar", "password", "reset", "x", "--data", "d", "--password-stdin"]).is_ok());
        for op in ops::OPS {
            let name = ops::cli_name(op);
            let words = std::iter::once("ambar").chain(name.split(' ')).chain(["--help"]);
            let help = Cli::try_parse_from(words).unwrap_err().kind();
            assert!(help == clap::error::ErrorKind::DisplayHelp || *op == "browse", "no command {name:?} for {op}");
        }
    }

    #[test]
    fn paths_become_project_relative() {
        let root = std::env::temp_dir().join(format!("ambar-cli-paths-{}", std::process::id()));
        std::fs::create_dir_all(root.join(".ambar")).unwrap();
        std::fs::create_dir_all(root.join("Content/Maps")).unwrap();
        let sub = root.join("Content");
        assert_eq!(
            to_project_paths(&sub, &["Maps/A.umap".into(), "../x.txt".into(), "*.uasset".into(), ".".into()]),
            ["Content/Maps/A.umap", "x.txt", "Content/*.uasset", "Content"]
        );
        assert_eq!(to_project_paths(&root, &[".".into()]), ["."]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Commands quoted in hints and "next:" lines, from every crate, must be accepted by the parser.
    fn quoted_commands(text: &str) -> Vec<String> {
        let mut out = Vec::new();
        for line in text.lines() {
            let mut rest = line;
            while let Some(i) = rest.find("`ambar ") {
                let tail = &rest[i + 1..];
                let end = tail.find('`').unwrap_or(tail.len());
                out.push(tail[..end].to_string());
                rest = &tail[end.min(tail.len())..];
            }
            if line.contains("next(t,") || line.contains(".hint(") {
                let mut rest = line;
                while let Some(i) = rest.find(": ambar ") {
                    let tail = &rest[i + 2..];
                    let mut end = tail.len();
                    let b = tail.as_bytes();
                    for (j, c) in b.iter().enumerate() {
                        if (*c == b'"' && (j == 0 || b[j - 1] != b'\\')) || b[j..].starts_with(b", ") {
                            end = j;
                            break;
                        }
                    }
                    out.push(tail[..end].to_string());
                    rest = &tail[end..];
                }
            }
        }
        out
    }

    fn words(cmd: &str) -> Vec<String> {
        let cmd = cmd.replace("\\\"", "\"");
        let cmd = cmd.split(" > ").next().unwrap_or_default().replace("[paths]", "");
        let mut out = Vec::new();
        let mut cur = String::new();
        let (mut quoted, mut angle, mut brace) = (false, false, false);
        for c in cmd.chars() {
            match c {
                '"' => quoted = !quoted,
                '<' if !quoted => angle = true,
                '>' if angle => {
                    angle = false;
                    cur.push('x');
                }
                '{' if !quoted => brace = true,
                '}' if brace => {
                    brace = false;
                    cur.push('1');
                }
                _ if angle || brace => {}
                ' ' if !quoted => {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                }
                c => cur.push(c),
            }
        }
        if !cur.is_empty() {
            out.push(cur);
        }
        // `a|b|c` alternatives: the first one stands for all.
        out.into_iter().map(|w| if w.starts_with('-') { w } else { w.split('|').next().unwrap().to_string() }).collect()
    }

    #[test]
    fn quoted_commands_parse() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut files = Vec::new();
        for dir in ["ambar/src", "client/src", "server/src", "core/src", "ambar/gui"] {
            for e in std::fs::read_dir(crates.join(dir)).unwrap().flatten() {
                let p = e.path();
                if matches!(p.extension().and_then(|x| x.to_str()), Some("rs" | "js")) {
                    files.push(p);
                }
            }
        }
        let mut checked = 0;
        let mut bad = Vec::new();
        for f in files {
            let text = std::fs::read_to_string(&f).unwrap();
            for cmd in quoted_commands(&text) {
                // Generic templates (`ambar {op} …`) and this test's own source are not commands.
                let first = cmd.split_whitespace().nth(1).unwrap_or_default();
                if cmd.contains("${") || !first.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '-') {
                    continue;
                }
                let mut argv = vec!["ambar".to_string()];
                argv.extend(words(&cmd).into_iter().skip(1));
                checked += 1;
                if let Err(e) = Cli::try_parse_from(&argv)
                    && !matches!(e.kind(), clap::error::ErrorKind::DisplayHelp)
                {
                    bad.push(format!("{}: `{cmd}` → {:?}: {}", f.display(), argv, e.kind()));
                }
            }
        }
        assert!(checked > 30, "only {checked} commands found");
        assert!(bad.is_empty(), "commands quoted in messages do not parse:\n{}", bad.join("\n"));
    }

    #[test]
    fn resolve_accepts_both_forms() {
        let cwd = std::env::temp_dir();
        for args in [["ambar", "resolve", "a", "--using", "theirs"], ["ambar", "resolve", "a", "--theirs", ""]] {
            let args: Vec<&str> = args.into_iter().filter(|a| !a.is_empty()).collect();
            let cli = Cli::try_parse_from(&args).unwrap();
            assert_eq!(to_op(cli.cmd.as_ref().unwrap(), &cwd).unwrap().1["using"], "theirs");
        }
        assert!(Cli::try_parse_from(["ambar", "resolve", "a", "--using", "mine", "--theirs"]).is_err());
    }

    #[test]
    fn what_an_update_did() {
        let text = |installed: Value, latest: &str, available: bool| {
            update_text(&json!({"installed": installed, "latest": latest, "available": available}))
        };
        assert_eq!(text(json!("0.2.0"), "0.2.0", true), "Ambar 0.2.0 is installed. Restart Ambar to use it.");
        assert_eq!(text(Value::Null, "0.1.0", false), "Ambar 0.1.0 is the latest version.");
        assert_eq!(text(Value::Null, "0.2.0", true), "Ambar 0.2.0 is available: run `ambar update`.");
    }

    #[test]
    fn dates() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(1_766_448_000), "2025-12-23");
        assert_eq!(bytes(1536), "1.5 KB");
    }
}
