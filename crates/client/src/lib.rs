//! The Ambar client: workspaces, sync, submit. Synchronous. See `docs/DESIGN.md` §7 and §11.

#![allow(clippy::too_many_arguments)]

use ambar_core::model::*;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use ambar_core::{AmbarError, Code, Result};
pub use remote::Remote;

pub mod config;
mod fsx;
mod merge;
mod protect;
pub mod remote;
mod scan;
mod state;
mod submit;
mod sync;
mod transfer;
mod trash;
mod workspace;

pub use workspace::Workspace;

/// Where this computer's Ambar configuration lives. `Home::default()` is `$AMBAR_HOME` or `~/.ambar`;
/// tests use [`Home::at`] to run several users in one process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Home(PathBuf);

impl Default for Home {
    fn default() -> Self {
        Home(home())
    }
}

impl Home {
    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Home(dir.into())
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
    /// Redeems an invite. `password`: the new account's, or the existing account's current one.
    pub fn join(&self, link: &str, name: Option<&str>, password: Option<&Secret>, remember: bool) -> Result<ServerEntry> {
        config::join(self, link, name, password, remember)
    }
    pub fn login(&self, l: &Login) -> Result<ServerEntry> {
        config::login(self, l)
    }
    /// Signs this computer out. False: the server could not be told, so its session stays open there.
    pub fn logout(&self, server: Option<&str>) -> Result<bool> {
        config::logout(self, server)
    }
    /// Signs out and removes the server with its pinned certificate from this computer: the only way to
    /// accept another certificate for it. False as in [`Home::logout`].
    pub fn forget(&self, server: Option<&str>) -> Result<bool> {
        config::forget(self, server)
    }
    /// Who this computer is signed in as, fresh from the server.
    pub fn account(&self, server: Option<&str>) -> Result<(ServerEntry, UserInfo)> {
        config::account(self, server)
    }
    /// A link with the server's addresses and certificate, for signing in on another computer.
    /// `at`: where the server is reachable, if known better than from this computer's own settings.
    pub fn server_link(&self, server: Option<&str>, at: Option<(Vec<String>, u16)>) -> Result<String> {
        config::server_link(self, server, at)
    }
    /// The entry of a joined server, by id or name; None = the only one.
    pub fn server(&self, server: Option<&str>) -> Result<ServerEntry> {
        Ok(config::find(self, server)?.entry)
    }
    /// Stores a session that was made on the server itself (`ambar host` for its own computer).
    pub fn adopt(&self, entry: ServerEntry, fingerprint: String, token: String) -> Result<ServerEntry> {
        config::store(self, entry, fingerprint, token, None)
    }
    pub fn servers(&self) -> Result<Vec<ServerEntry>> {
        config::servers(self)
    }
    pub fn known_workspaces(&self) -> Result<Vec<KnownWorkspace>> {
        config::known_workspaces(self)
    }
    pub fn admin(&self, server: Option<&str>) -> Result<Remote> {
        config::remote(self, server)
    }
}

/// `$AMBAR_HOME` or `~/.ambar`.
pub fn home() -> PathBuf {
    if let Some(h) = std::env::var_os("AMBAR_HOME").filter(|h| !h.is_empty()) {
        return PathBuf::from(h);
    }
    let user = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    user.join(".ambar")
}

/// How to sign in: with a server link, or to a server this computer knows already.
#[derive(Debug, Clone, Copy)]
pub struct Login<'a> {
    pub link: Option<&'a str>,
    /// Id or name; None = the only one.
    pub server: Option<&'a str>,
    /// None = the one who was signed in last.
    pub user: Option<&'a str>,
    pub password: &'a Secret,
    pub remember: bool,
}

pub fn servers() -> Result<Vec<ServerEntry>> {
    Home::default().servers()
}

/// Workspaces this computer knows about (GUI start page). Ones whose folder vanished are left out.
pub fn known_workspaces() -> Result<Vec<KnownWorkspace>> {
    Home::default().known_workspaces()
}

/// A connection to a server for account-level operations. `server`: id or name; None = the only one.
pub fn admin(server: Option<&str>) -> Result<Remote> {
    Home::default().admin(server)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownWorkspace {
    pub root: String,
    pub project: String,
    pub server_id: String,
}

pub trait Progress: Send + Sync {
    fn update(&self, stage: &str, done: u64, total: u64);
}

/// Reports nothing.
pub struct Silent;
impl Progress for Silent {
    fn update(&self, _: &str, _: u64, _: u64) {}
}

#[derive(Clone)]
pub struct Ctx {
    /// Labels locks and changes as made by an AI agent.
    pub agent: Option<String>,
    pub progress: Arc<dyn Progress>,
}

impl Default for Ctx {
    fn default() -> Self {
        Ctx { agent: None, progress: Arc::new(Silent) }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmitOpts {
    #[serde(default)]
    pub keep_locks: bool,
    #[serde(default)]
    pub confirm_mass_delete: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Using {
    /// Keep my bytes, rebased onto theirs.
    Mine,
    /// My bytes to the trash, take theirs.
    Theirs,
    /// I merged the file by hand.
    Merged,
}
