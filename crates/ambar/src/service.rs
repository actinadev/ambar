//! `ambar service install|uninstall|status`: start `ambar host` when the user logs in.
//!
//! Windows: a minimised shortcut in the Startup folder. macOS: a LaunchAgent. Linux: a systemd user unit.
//! Nothing here needs administrator rights.

use ambar_core::{AmbarError, Result};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

const LABEL: &str = "com.ambar.host";

pub struct Plan {
    /// The file that makes it start at login.
    pub file: PathBuf,
    pub content: String,
}

fn exe() -> Result<PathBuf> {
    std::env::current_exe().map_err(AmbarError::from)
}

fn home_dir() -> Result<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).map(PathBuf::from).ok_or_else(|| AmbarError::internal("cannot find the home folder"))
}

fn startup_file() -> Result<PathBuf> {
    if cfg!(windows) {
        let appdata = std::env::var_os("APPDATA").ok_or_else(|| AmbarError::internal("APPDATA is not set"))?;
        Ok(PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs\Startup\Ambar host.lnk"))
    } else if cfg!(target_os = "macos") {
        Ok(home_dir()?.join("Library/LaunchAgents").join(format!("{LABEL}.plist")))
    } else {
        let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or(home_dir()?.join(".config"));
        Ok(base.join("systemd/user/ambar.service"))
    }
}

fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// systemd `ExecStart` quoting: double quotes, with `\` and `"` escaped, `%` doubled.
fn systemd_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%"))
}

/// PowerShell script that creates the Windows shortcut (WindowStyle 7 = minimised).
pub fn windows_script(lnk: &Path, exe: &Path, data: &Path) -> String {
    let args = format!("host --data \"{}\"", data.display());
    format!(
        "$s = (New-Object -ComObject WScript.Shell).CreateShortcut({lnk}); $s.TargetPath = {exe}; $s.Arguments = {args}; \
         $s.WorkingDirectory = {dir}; $s.WindowStyle = 7; $s.Description = 'Ambar server'; $s.Save()",
        lnk = ps_quote(&lnk.display().to_string()),
        exe = ps_quote(&exe.display().to_string()),
        args = ps_quote(&args),
        dir = ps_quote(&data.display().to_string()),
    )
}

pub fn launch_agent(exe: &Path, data: &Path, log: &Path) -> String {
    let x = |p: &Path| xml_escape(&p.display().to_string());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>host</string>
    <string>--data</string>
    <string>{data}</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>ThrottleInterval</key><integer>30</integer>
  <key>StandardOutPath</key><string>{log}</string>
  <key>StandardErrorPath</key><string>{log}</string>
</dict>
</plist>
"#,
        exe = x(exe),
        data = x(data),
        log = x(log),
    )
}

pub fn systemd_unit(exe: &Path, data: &Path) -> String {
    format!(
        "[Unit]\nDescription=Ambar server\nWants=network-online.target\nAfter=network-online.target tailscaled.service\n\n\
         [Service]\nExecStart={} host --data {}\nRestart=on-failure\nRestartSec=10\n\n\
         [Install]\nWantedBy=default.target\n",
        systemd_quote(&exe.display().to_string()),
        systemd_quote(&data.display().to_string()),
    )
}

pub fn plan(data: &Path) -> Result<Plan> {
    let file = startup_file()?;
    let exe = exe()?;
    let content = if cfg!(windows) {
        windows_script(&file, &exe, data)
    } else if cfg!(target_os = "macos") {
        launch_agent(&exe, data, &data.join("host.log"))
    } else {
        systemd_unit(&exe, data)
    };
    Ok(Plan { file, content })
}

fn run(cmd: &mut Command) -> Result<()> {
    // The app has no console; without this a window would flash up for the helper.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(cmd, 0x0800_0000); // CREATE_NO_WINDOW
    let out = cmd.output().map_err(AmbarError::from)?;
    if out.status.success() {
        Ok(())
    } else {
        Err(AmbarError::internal(format!("{:?} failed: {}", cmd.get_program(), String::from_utf8_lossy(&out.stderr).trim())))
    }
}

pub fn install(data: &Path) -> Result<Value> {
    if !ambar_server::Server::is_initialised(data) {
        return Err(AmbarError::new(ambar_core::Code::NotFound, format!("No server in {}.", data.display()))
            .hint("Run `ambar host` once first, then `ambar service install`."));
    }
    let p = plan(data)?;
    if let Some(dir) = p.file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if cfg!(windows) {
        run(Command::new(crate::net::system_exe("powershell")).args(["-NoProfile", "-NonInteractive", "-Command", &p.content]))?;
    } else if cfg!(target_os = "macos") {
        std::fs::write(&p.file, &p.content)?;
        let _ = Command::new(crate::net::system_exe("launchctl")).arg("unload").arg(&p.file).output();
        run(Command::new(crate::net::system_exe("launchctl")).arg("load").arg("-w").arg(&p.file))?;
    } else {
        std::fs::write(&p.file, &p.content)?;
        run(Command::new(crate::net::system_exe("systemctl")).args(["--user", "daemon-reload"]))?;
        run(Command::new(crate::net::system_exe("systemctl")).args(["--user", "enable", "--now", "ambar.service"]))?;
    }
    Ok(json!({"installed": true, "file": p.file, "data": data}))
}

pub fn uninstall() -> Result<Value> {
    let file = startup_file()?;
    let existed = file.exists();
    if cfg!(target_os = "macos") && existed {
        let _ = Command::new(crate::net::system_exe("launchctl")).arg("unload").arg("-w").arg(&file).output();
    } else if !cfg!(windows) && existed {
        let _ = Command::new(crate::net::system_exe("systemctl")).args(["--user", "disable", "--now", "ambar.service"]).output();
    }
    if existed {
        std::fs::remove_file(&file)?;
    }
    Ok(json!({"installed": false, "removed": existed, "file": file}))
}

pub fn status() -> Result<Value> {
    let file = startup_file()?;
    Ok(json!({"installed": file.exists(), "file": file}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_shortcut_script() {
        let s = windows_script(
            Path::new(r"C:\Users\O'Neil\Startup\Ambar host.lnk"),
            Path::new(r"C:\Tools\ambar.exe"),
            Path::new(r"D:\Ambar Data"),
        );
        assert!(s.contains("CreateShortcut('C:\\Users\\O''Neil\\Startup\\Ambar host.lnk')"));
        assert!(s.contains("$s.TargetPath = 'C:\\Tools\\ambar.exe'"));
        assert!(s.contains("$s.Arguments = 'host --data \"D:\\Ambar Data\"'"));
        assert!(s.contains("$s.WindowStyle = 7"));
        assert!(s.ends_with("$s.Save()"));
    }

    #[test]
    fn launch_agent_plist() {
        let s = launch_agent(Path::new("/Apps/A&B/ambar"), Path::new("/Users/x/.ambar/server"), Path::new("/tmp/h.log"));
        assert!(s.contains("<string>/Apps/A&amp;B/ambar</string>"));
        assert!(s.contains("<string>host</string>\n    <string>--data</string>\n    <string>/Users/x/.ambar/server</string>"));
        assert!(s.contains("<key>RunAtLoad</key><true/>"));
        assert!(s.contains(LABEL));
    }

    #[test]
    fn systemd_user_unit() {
        let s = systemd_unit(Path::new("/opt/am bar/ambar"), Path::new("/home/x/100%/server"));
        assert!(s.contains("ExecStart=\"/opt/am bar/ambar\" host --data \"/home/x/100%%/server\"\n"));
        assert!(s.contains("WantedBy=default.target"));
        assert!(s.contains("Restart=on-failure"));
    }
}
