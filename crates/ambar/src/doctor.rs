//! `ambar doctor`: checks that each come with a concrete fix.

use crate::ops::OpCtx;
use ambar_core::model::{CheckLevel, DoctorCheck, DoctorReport, FileState, Warning};
use std::path::Path;
use std::time::Instant;

fn check(level: CheckLevel, title: &str, detail: impl Into<String>, fix: Option<String>) -> DoctorCheck {
    DoctorCheck { level, title: title.into(), detail: detail.into(), fix }
}

pub fn run(ctx: &OpCtx) -> DoctorReport {
    let mut out = Vec::new();
    out.push(check(CheckLevel::Ok, "Version", format!("ambar {}", env!("CARGO_PKG_VERSION")), None));

    servers(&mut out);
    tailscale(&mut out);

    let ws = ambar_client::Workspace::open(&ctx.dir, ambar_client::Ctx { agent: ctx.agent.clone(), progress: ctx.progress.clone() });
    let root = ws.as_ref().ok().map(|w| std::path::PathBuf::from(w.info().root));
    match &ws {
        Ok(w) => workspace(w, &mut out),
        Err(_) => out.push(check(
            CheckLevel::Ok,
            "Workspace",
            format!("{} is not inside a workspace; workspace checks skipped.", ctx.dir.display()),
            None,
        )),
    }

    let data = crate::host::hosted_data_dir();
    let hosting = ambar_server::Server::is_initialised(&data);
    for (what, dir) in [("Workspace", root.as_deref()), ("Server data", hosting.then_some(data.as_path()))] {
        if let Some(dir) = dir {
            disk(what, dir, &mut out);
            cloud_folder(what, dir, &mut out);
        }
    }
    if hosting {
        firewall(&mut out);
        backup(&data, &mut out);
    }
    long_paths(&mut out);
    DoctorReport { checks: out }
}

fn servers(out: &mut Vec<DoctorCheck>) {
    let list = match ambar_client::servers() {
        Ok(l) => l,
        Err(e) => {
            out.push(check(CheckLevel::Fail, "Configuration", e.message, e.hint));
            return;
        }
    };
    if list.is_empty() {
        out.push(check(
            CheckLevel::Warn,
            "Servers",
            "This computer has not joined any server yet.",
            Some("Ask for an invite and run `ambar join <link>`, or start your own with `ambar host`.".into()),
        ));
    }
    for s in list {
        let title = format!("Server {}", s.name);
        let start = Instant::now();
        let me = ambar_client::admin(Some(&s.server_id)).and_then(|r| {
            let me = r.me()?;
            let info = r.info()?;
            Ok((me, info))
        });
        let ms = start.elapsed().as_millis();
        match me {
            Ok((me, info)) => {
                let slow = ms > 500;
                out.push(check(
                    if slow { CheckLevel::Warn } else { CheckLevel::Ok },
                    &title,
                    format!(
                        "reachable at {} in {ms} ms; you are {} ({})",
                        s.addresses.join(", "),
                        me.name,
                        format!("{:?}", me.role).to_lowercase()
                    ),
                    slow.then(|| "The connection is slow. With Tailscale, check `tailscale ping <host>` shows a direct connection.".into()),
                ));
                if !me.password_set {
                    out.push(check(
                        CheckLevel::Warn,
                        &format!("{title} password"),
                        "your account has no password yet, so you cannot sign in on another computer or once this sign-in ends",
                        Some("Choose one with `ambar password`.".into()),
                    ));
                }
                if info.version != env!("CARGO_PKG_VERSION") {
                    out.push(check(
                        CheckLevel::Warn,
                        &format!("{title} version"),
                        format!("server runs {}, this computer {}", info.version, env!("CARGO_PKG_VERSION")),
                        Some("Install the same Ambar version on every computer.".into()),
                    ));
                }
            }
            Err(e) => {
                let fix = match e.code {
                    ambar_core::Code::Unauthorized => {
                        "Sign in again with `ambar login`. If your access was revoked, ask the admin for a new invite and run `ambar join <link>`.".into()
                    }
                    ambar_core::Code::ServerIdentity => {
                        e.hint.clone().unwrap_or_default()
                    }
                    _ => e.hint.clone().unwrap_or_else(|| {
                        "Make sure the host computer is on and `ambar host` is running there; if you use Tailscale, make sure both computers are connected.".into()
                    }),
                };
                out.push(check(CheckLevel::Fail, &title, e.message, Some(fix)));
            }
        }
    }
}

fn tailscale(out: &mut Vec<DoctorCheck>) {
    let ts = crate::net::tailscale();
    out.push(if ts.running {
        let addr = ts.dns_name.clone().or(ts.address().map(|a| a.to_string())).unwrap_or_default();
        check(CheckLevel::Ok, "Tailscale", format!("connected as {addr}"), None)
    } else if ts.installed {
        check(
            CheckLevel::Warn,
            "Tailscale",
            format!("installed but not connected (state: {})", if ts.state.is_empty() { "unknown" } else { &ts.state }),
            Some("Open Tailscale and log in (or run `tailscale up`).".into()),
        )
    } else {
        check(
            CheckLevel::Warn,
            "Tailscale",
            "not installed",
            Some("Recommended for working with friends over the internet: https://tailscale.com/download".into()),
        )
    });
}

fn workspace(w: &ambar_client::Workspace, out: &mut Vec<DoctorCheck>) {
    let info = w.info();
    match w.status(&[], false) {
        Ok(s) => {
            let detail = format!(
                "{} at {} (project {}, change {} of {}), {} local changes",
                info.user,
                info.root,
                info.project.name,
                s.synced_to,
                s.head,
                s.changes.len()
            );
            if s.conflicts > 0 {
                out.push(check(
                    CheckLevel::Warn,
                    "Workspace",
                    format!("{detail}, {} conflicts", s.conflicts),
                    Some("Run `ambar status`, then `ambar resolve <path> --using mine|theirs|merged`.".into()),
                ));
            } else {
                out.push(check(CheckLevel::Ok, "Workspace", detail, None));
            }
            let unlocked = s.changes.iter().filter(|f| f.warnings.contains(&Warning::NotCheckedOut)).count();
            let blocked = s.changes.iter().filter(|f| f.warnings.contains(&Warning::LockedByOther)).count();
            let readonly_mine = s.checked_out.iter().filter(|f| !f.writable).count();
            let modified_readonly = s.changes.iter().filter(|f| f.lockable && !f.writable && f.state == FileState::Modified).count();
            if blocked > 0 {
                out.push(check(
                    CheckLevel::Fail,
                    "Locks",
                    format!("{blocked} files changed here are locked by someone else and cannot be submitted"),
                    Some(
                        "Talk to the lock holder; then `ambar revert <path>` (your copy goes to the trash) or wait for their submit."
                            .into(),
                    ),
                ));
            }
            if unlocked > 0 || readonly_mine > 0 || modified_readonly > 0 {
                out.push(check(
                    CheckLevel::Warn,
                    "Locks",
                    format!("{unlocked} lockable files changed without checkout, {readonly_mine} checked-out files are read-only"),
                    Some("Run `ambar edit <path>` for each changed lockable file before someone else takes it.".into()),
                ));
            } else if blocked == 0 {
                out.push(check(
                    CheckLevel::Ok,
                    "Locks",
                    format!("{} files checked out here, {} locked by others", s.checked_out.len(), s.others.len()),
                    None,
                ));
            }
        }
        Err(e) => out.push(check(CheckLevel::Fail, "Workspace", e.message, e.hint)),
    }
    let root = Path::new(&info.root);
    let (found, sub) = ambar_core::rules::find_engine(root);
    let engine = if info.project.engine == ambar_core::model::Engine::Other { found } else { info.project.engine };
    let root = &if engine == found { root.join(sub) } else { root.to_path_buf() };
    if let Some(target) = crate::plugins::target(engine) {
        if crate::plugins::is_installed(root, engine) {
            out.push(check(CheckLevel::Ok, "Engine plugin", format!("{target} is installed"), None));
        } else {
            out.push(check(
                CheckLevel::Warn,
                "Engine plugin",
                format!("{engine:?} project without the Ambar plugin"),
                Some("Run `ambar plugin install` to see locks and check out files from inside the editor.".into()),
            ));
        }
    }
}

fn disk(what: &str, dir: &Path, out: &mut Vec<DoctorCheck>) {
    let Ok(free) = fs2::available_space(dir) else { return };
    let gib = free as f64 / (1u64 << 30) as f64;
    let title = format!("{what} disk space");
    out.push(if gib < 5.0 {
        check(
            CheckLevel::Warn,
            &title,
            format!("{gib:.1} GiB free on the drive of {}", dir.display()),
            Some("Free some space: empty old trash entries (`ambar trash`), or move the folder to a bigger drive.".into()),
        )
    } else {
        check(CheckLevel::Ok, &title, format!("{gib:.0} GiB free"), None)
    });
}

/// Folders kept in sync by a cloud drive: it fights Ambar over the same files.
pub fn cloud_name(dir: &Path) -> Option<&'static str> {
    let s = dir.to_string_lossy().to_lowercase().replace('\\', "/");
    for var in ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"] {
        if let Some(v) = std::env::var_os(var) {
            let v = v.to_string_lossy().to_lowercase().replace('\\', "/");
            if !v.is_empty() && s.starts_with(&v) {
                return Some("OneDrive");
            }
        }
    }
    let segs: Vec<&str> = s.split('/').collect();
    if segs.iter().any(|g| *g == "onedrive" || g.starts_with("onedrive - ")) {
        return Some("OneDrive");
    }
    if segs.iter().any(|g| *g == "dropbox" || g.starts_with("dropbox (")) {
        return Some("Dropbox");
    }
    if s.contains("/library/mobile documents/") || segs.contains(&"icloud drive") || segs.contains(&"icloudrive") {
        return Some("iCloud Drive");
    }
    if segs.contains(&"google drive") || segs.contains(&"googledrive") {
        return Some("Google Drive");
    }
    None
}

fn cloud_folder(what: &str, dir: &Path, out: &mut Vec<DoctorCheck>) {
    if let Some(cloud) = cloud_name(dir) {
        out.push(check(
            CheckLevel::Warn,
            &format!("{what} folder"),
            format!("{} is inside {cloud}, which syncs the same files and can corrupt them or fight over locks", dir.display()),
            Some(format!("Move it out of {cloud}, for example to C:\\Projects or ~/Projects.")),
        ));
    }
}

/// The team's whole history lives on this one computer: a missing backup is the biggest real risk.
fn backup(data: &Path, out: &mut Vec<DoctorCheck>) {
    let cfg = crate::host::read_config(data);
    if let Some(e) = cfg.as_ref().and_then(|c| c.discord.as_ref()?.error.clone()) {
        out.push(check(CheckLevel::Warn, "Discord", format!("the last message was not posted: {}", e.message), e.hint));
    }
    if let Some(e) = cfg.as_ref().and_then(|c| c.daily_backup.as_ref()?.error.clone()) {
        out.push(check(CheckLevel::Warn, "Daily backup", e.message, e.hint));
    }
    let last = cfg.and_then(|c| c.last_backup);
    let fix = Some(format!(
        "Copy the server to another disk (an external drive or a NAS): ambar backup --to <folder>  (incremental, safe while it runs; data in {})",
        data.display()
    ));
    let days = last.map(|t| (crate::host::now() - t) / 86400);
    out.push(match days {
        None => check(CheckLevel::Warn, "Backup", "The server has never been backed up.", fix),
        Some(d) if d > 14 => check(CheckLevel::Warn, "Backup", format!("The last backup is {d} days old."), fix),
        Some(d) => check(CheckLevel::Ok, "Backup", format!("last backup {d} days ago"), None),
    });
}

fn firewall(out: &mut Vec<DoctorCheck>) {
    if !cfg!(windows) {
        return;
    }
    let exists = crate::net::run_with_timeout(
        std::process::Command::new(crate::net::system_exe("netsh")).args(["advfirewall", "firewall", "show", "rule", "name=Ambar"]),
        std::time::Duration::from_secs(5),
    )
    .is_some_and(|o| String::from_utf8_lossy(&o).contains("Ambar"));
    if exists {
        out.push(check(CheckLevel::Ok, "Windows Firewall", "a rule named Ambar exists", None));
        return;
    }
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "ambar.exe".into());
    out.push(check(
        CheckLevel::Warn,
        "Windows Firewall",
        "You host a server, and Windows may block other computers from reaching it.",
        Some(format!(
            "If friends cannot connect, run this in an administrator PowerShell (allows only Ambar, only on private networks): \
             New-NetFirewallRule -DisplayName Ambar -Direction Inbound -Action Allow -Profile Private -Program \"{exe}\""
        )),
    ));
}

fn long_paths(out: &mut Vec<DoctorCheck>) {
    if !cfg!(windows) {
        return;
    }
    let enabled = crate::net::run_with_timeout(
        std::process::Command::new(crate::net::system_exe("reg")).args([
            "query",
            r"HKLM\SYSTEM\CurrentControlSet\Control\FileSystem",
            "/v",
            "LongPathsEnabled",
        ]),
        std::time::Duration::from_secs(5),
    )
    .is_some_and(|o| String::from_utf8_lossy(&o).contains("0x1"));
    out.push(if enabled {
        check(CheckLevel::Ok, "Long paths", "Windows long path support is on", None)
    } else {
        check(
            CheckLevel::Warn,
            "Long paths",
            "Windows long path support is off; Unreal projects often have paths over 260 characters",
            Some(
                "In an administrator PowerShell: New-ItemProperty -Path HKLM:\\SYSTEM\\CurrentControlSet\\Control\\FileSystem \
                 -Name LongPathsEnabled -Value 1 -PropertyType DWORD -Force"
                    .into(),
            ),
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_cloud_folders() {
        assert_eq!(cloud_name(Path::new(r"C:\Users\a\OneDrive\Game")), Some("OneDrive"));
        assert_eq!(cloud_name(Path::new(r"C:\Users\a\OneDrive - Studio\Game")), Some("OneDrive"));
        assert_eq!(cloud_name(Path::new("/Users/a/Dropbox/Game")), Some("Dropbox"));
        assert_eq!(cloud_name(Path::new("/Users/a/Library/Mobile Documents/com~apple~CloudDocs/G")), Some("iCloud Drive"));
        assert_eq!(cloud_name(Path::new(r"D:\Projects\Game")), None);
    }
}
