//! What this computer can be reached at: Tailscale (read-only, through its own CLI) and the LAN.
//!
//! Ambar never logs in or out of Tailscale and never changes its settings.

use serde::Serialize;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct Tailscale {
    pub installed: bool,
    /// Logged in and connected (`BackendState == "Running"`).
    pub running: bool,
    /// Raw `BackendState`: Running, Stopped, NeedsLogin, NoState… Empty when unknown.
    pub state: String,
    /// MagicDNS name without the trailing dot.
    pub dns_name: Option<String>,
    pub ips: Vec<IpAddr>,
}

impl Tailscale {
    /// The address to show a person: the IPv4 if there is one.
    pub fn address(&self) -> Option<IpAddr> {
        self.ips.iter().find(|ip| ip.is_ipv4()).or(self.ips.first()).copied()
    }
}

/// Where to look for the Tailscale CLI: the usual install locations first, then the absolute
/// entries of PATH. Never the current directory, which may be a workspace full of other people's
/// files.
fn candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let exe = if cfg!(windows) { "tailscale.exe" } else { "tailscale" };
    if cfg!(windows) {
        for var in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
            if let Some(p) = std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()) {
                out.push(p.join("Tailscale").join("tailscale.exe"));
            }
        }
        out.push(PathBuf::from(r"C:\Program Files\Tailscale\tailscale.exe"));
    } else if cfg!(target_os = "macos") {
        out.push("/Applications/Tailscale.app/Contents/MacOS/Tailscale".into());
        out.push("/usr/local/bin/tailscale".into());
        out.push("/opt/homebrew/bin/tailscale".into());
    } else {
        out.push("/usr/bin/tailscale".into());
        out.push("/usr/sbin/tailscale".into());
        out.push("/usr/local/bin/tailscale".into());
    }
    if let Some(path) = std::env::var_os("PATH") {
        out.extend(absolute_dirs(&path).map(|d| d.join(exe)));
    }
    let mut seen = Vec::new();
    out.retain(|p| {
        let fresh = !seen.contains(p);
        seen.push(p.clone());
        fresh
    });
    out
}

/// The absolute directories of a PATH-like value; relative entries (".", "bin", empty) are dropped.
fn absolute_dirs(path: &std::ffi::OsStr) -> impl Iterator<Item = PathBuf> + '_ {
    std::env::split_paths(path).filter(|d| d.is_absolute())
}

/// The full path of an operating-system program, so that launching it never picks up a file of
/// the same name from the current directory or PATH (`Command::new("x")` on Windows looks in the
/// application and current directories too).
pub fn system_exe(name: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("windir"))
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        match name {
            "explorer" => root.join("explorer.exe"),
            "powershell" => root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
            _ => root.join("System32").join(format!("{name}.exe")),
        }
    }
    #[cfg(not(windows))]
    {
        let dirs = ["/usr/bin", "/bin", "/usr/sbin", "/sbin", "/usr/local/bin"];
        dirs.iter().map(|d| PathBuf::from(d).join(name)).find(|p| p.is_file()).unwrap_or_else(|| PathBuf::from("/usr/bin").join(name))
    }
}

pub fn tailscale_exe() -> Option<PathBuf> {
    candidates().into_iter().find(|p| p.is_file())
}

/// Asks the local Tailscale for its state. Takes at most a few seconds.
pub fn tailscale() -> Tailscale {
    // For tests, whose result must not depend on this computer's Tailscale.
    if std::env::var_os("AMBAR_NO_TAILSCALE").is_some() {
        return Tailscale::default();
    }
    let Some(exe) = tailscale_exe() else { return Tailscale::default() };
    let mut ts = Tailscale { installed: true, ..Default::default() };
    if let Some(out) = run_with_timeout(Command::new(exe).args(["status", "--json"]), Duration::from_secs(5)) {
        parse_status(&out, &mut ts);
    }
    ts
}

pub(crate) fn parse_status(json: &[u8], ts: &mut Tailscale) {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(json) else { return };
    ts.state = v["BackendState"].as_str().unwrap_or_default().to_string();
    ts.running = ts.state == "Running";
    if !ts.running {
        return;
    }
    let me = &v["Self"];
    ts.dns_name = me["DNSName"].as_str().map(|s| s.trim_end_matches('.').to_string()).filter(|s| !s.is_empty());
    let ips = me["TailscaleIPs"].as_array().or(v["TailscaleIPs"].as_array());
    ts.ips = ips.into_iter().flatten().filter_map(|s| s.as_str()?.parse().ok()).collect();
}

/// Runs a command and returns its stdout if it finishes in time (successfully or not).
pub fn run_with_timeout(cmd: &mut Command, limit: Duration) -> Option<Vec<u8>> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        std::io::Read::read_to_end(&mut stdout, &mut buf).ok();
        buf
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    reader.join().ok()
}

pub fn is_tailscale_ip(ip: IpAddr) -> bool {
    match ip {
        // 100.64.0.0/10 (CGNAT range Tailscale assigns from)
        IpAddr::V4(v4) => v4.octets()[0] == 100 && (v4.octets()[1] & 0xC0) == 64,
        // fd7a:115c:a1e0::/48
        IpAddr::V6(v6) => v6.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

/// Whether an advertised address (name or IP) goes through Tailscale.
pub fn is_tailscale_address(addr: &str) -> bool {
    addr.ends_with(".ts.net") || addr.parse().is_ok_and(is_tailscale_ip)
}

/// Private IPv4 addresses of this computer's LAN interface.
///
/// Uses the routing table through an unconnected-in-practice UDP socket ("connect" sends nothing):
/// this finds the interface that carries the default route, which is the one friends in the same
/// house can reach. Machines with several LANs get only the main one.
pub fn lan_addresses() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    for probe in ["192.168.0.1:9", "10.0.0.1:9", "8.8.8.8:9"] {
        let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else { continue };
        if sock.connect(probe).is_err() {
            continue;
        }
        if let Ok(local) = sock.local_addr()
            && let IpAddr::V4(v4) = local.ip()
            && v4.is_private()
            && !is_tailscale_ip(local.ip())
            && !out.contains(&v4)
        {
            out.push(v4);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_running_and_stopped() {
        let running =
            br#"{"BackendState":"Running","Self":{"DNSName":"pc.tail1.ts.net.","TailscaleIPs":["100.101.102.103","fd7a:115c:a1e0::1"]}}"#;
        let mut ts = Tailscale { installed: true, ..Default::default() };
        parse_status(running, &mut ts);
        assert!(ts.running);
        assert_eq!(ts.dns_name.as_deref(), Some("pc.tail1.ts.net"));
        assert_eq!(ts.address().unwrap().to_string(), "100.101.102.103");
        assert_eq!(ts.ips.len(), 2);

        let mut ts = Tailscale { installed: true, ..Default::default() };
        parse_status(br#"{"BackendState":"NoState","TailscaleIPs":null,"Self":{"DNSName":""}}"#, &mut ts);
        assert!(!ts.running && ts.ips.is_empty() && ts.dns_name.is_none());
        assert_eq!(ts.state, "NoState");
    }

    #[test]
    fn tailscale_ranges() {
        assert!(is_tailscale_address("100.64.0.1"));
        assert!(is_tailscale_address("100.127.255.1"));
        assert!(!is_tailscale_address("100.128.0.1"));
        assert!(is_tailscale_address("pc.tail1.ts.net"));
        assert!(is_tailscale_address("fd7a:115c:a1e0::5"));
        assert!(!is_tailscale_address("192.168.1.5"));
    }

    #[test]
    fn lookups_never_use_relative_paths() {
        let sep = if cfg!(windows) { ";" } else { ":" };
        let abs = if cfg!(windows) { r"C:\Tools" } else { "/opt/tools" };
        let path = std::ffi::OsString::from(format!(".{sep}{sep}bin{sep}{abs}{sep}..\\x"));
        let dirs: Vec<_> = absolute_dirs(&path).collect();
        assert_eq!(dirs, vec![PathBuf::from(abs)]);
        assert!(candidates().iter().all(|p| p.is_absolute()));
        // Fixed install locations come before anything from PATH.
        let first = candidates().into_iter().next().unwrap();
        if cfg!(windows) {
            assert!(first.ends_with(r"Tailscale\tailscale.exe"));
        }
        for name in ["explorer", "powershell", "rundll32", "reg", "netsh", "hostname", "open", "xdg-open"] {
            assert!(system_exe(name).is_absolute(), "{name}");
        }
        #[cfg(windows)]
        assert!(system_exe("powershell").is_file() && system_exe("rundll32").is_file() && system_exe("explorer").is_file());
    }

    #[test]
    fn real_machine_does_not_hang() {
        // Whatever the state here, the call must return quickly and consistently.
        let ts = tailscale();
        assert!(ts.installed || !ts.running);
        for a in lan_addresses() {
            assert!(a.is_private());
        }
    }
}
