//! Drives the real binary: two users with separate homes, a host, the CLI, MCP over stdio and the GUI backend.

#[path = "common/webhook.rs"]
mod webhook;

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const EXE: &str = env!("CARGO_BIN_EXE_ambar");

/// Everybody's password unless a test says otherwise.
const PASSWORD: &str = "test horse battery";

/// Kills the child when the test ends, also on panic.
struct Proc(Child);
impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Env {
    root: PathBuf,
}

impl Env {
    fn new(name: &str) -> Self {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("ambar-e2e-{name}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        Env { root }
    }
    fn home(&self, user: &str) -> PathBuf {
        self.root.join(format!("home-{user}"))
    }
    fn cmd(&self, user: &str, dir: &Path) -> Command {
        let mut c = Command::new(EXE);
        c.env("AMBAR_HOME", self.home(user))
            .env("AMBAR_NO_BROWSER", "1")
            .env("AMBAR_NO_TAILSCALE", "1")
            .env("NO_COLOR", "1")
            .env_remove("AMBAR_AGENT")
            .current_dir(dir)
            .stdin(Stdio::null());
        c
    }
    /// Runs `ambar --json …` and returns (exit code, envelope).
    fn json(&self, user: &str, dir: &Path, args: &[&str]) -> (i32, Value) {
        let out = self.cmd(user, dir).arg("--json").args(args).output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let v: Value = serde_json::from_str(stdout.trim())
            .unwrap_or_else(|e| panic!("{args:?}: not JSON ({e}): {stdout}\nstderr: {}", String::from_utf8_lossy(&out.stderr)));
        (out.status.code().unwrap_or(-1), v)
    }
    /// Like `json`, with lines on standard input. The output must not repeat any of them.
    fn typed(&self, user: &str, args: &[&str], lines: &[&str]) -> (i32, Value) {
        let mut child = self
            .cmd(user, &self.root)
            .arg("--json")
            .args(args)
            .env("AMBAR_LOG", "trace")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // The program may end without reading.
        let _ = child.stdin.take().unwrap().write_all((lines.join("\n") + "\n").as_bytes());
        let out = child.wait_with_output().unwrap();
        let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        for l in lines {
            assert!(!stdout.contains(l) && !stderr.contains(l), "{args:?} shows a password: {stdout}{stderr}");
        }
        let v = serde_json::from_str(stdout.trim()).unwrap_or_else(|e| panic!("{args:?}: not JSON ({e}): {stdout}\nstderr: {stderr}"));
        (out.status.code().unwrap_or(-1), v)
    }
    fn typed_ok(&self, user: &str, args: &[&str], lines: &[&str]) -> Value {
        let (code, v) = self.typed(user, args, lines);
        assert!(code == 0 && v["ok"] == true, "{args:?} failed with {code}: {v}");
        v["data"].clone()
    }
    fn code(&self, user: &str, args: &[&str]) -> String {
        self.json(user, &self.root, args).1["error"]["code"].as_str().unwrap_or("none").to_string()
    }
    /// Starts `ambar host` and returns it with its summary line.
    fn host(&self, user: &str, data: &Path, port: u16, args: &[&str], password: Option<&str>) -> (Proc, Value) {
        let mut c = self.cmd(user, &self.root);
        c.args(["--json", "host", "--port", &port.to_string(), "--address", "127.0.0.1", "--data"]).arg(data).args(args);
        if password.is_some() {
            c.arg("--password-stdin").stdin(Stdio::piped());
        }
        let mut p = Proc(c.stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap());
        if let Some(pw) = password {
            // Left open: one line is enough.
            let mut stdin = p.0.stdin.take().unwrap();
            writeln!(stdin, "{pw}").unwrap();
            p.0.stdin = Some(stdin);
        }
        let line = first_line(&mut p.0, Duration::from_secs(30));
        let v = serde_json::from_str(line.trim()).unwrap_or_else(|e| panic!("host summary ({e}): {line}"));
        (p, v)
    }
    fn ok(&self, user: &str, dir: &Path, args: &[&str]) -> Value {
        let (code, v) = self.json(user, dir, args);
        assert!(code == 0 && v["ok"] == true, "{args:?} failed with {code}: {v}");
        v["data"].clone()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// First stdout line of a child, within a time limit.
fn first_line(child: &mut Child, limit: Duration) -> String {
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut r = BufReader::new(stdout);
        let mut line = String::new();
        let _ = r.read_line(&mut line);
        let _ = tx.send(line);
        // Keep draining so the child never blocks on a full pipe.
        let _ = std::io::copy(&mut r, &mut std::io::sink());
    });
    rx.recv_timeout(limit).expect("no output in time")
}

struct Mcp {
    _proc: Proc,
    stdin: ChildStdin,
    rx: mpsc::Receiver<String>,
    next_id: u64,
}

impl Mcp {
    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.stdin, "{msg}").unwrap();
        self.stdin.flush().unwrap();
        let line = self.rx.recv_timeout(Duration::from_secs(30)).expect("MCP reply");
        let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("stdout must be protocol only ({e}): {line}"));
        assert_eq!(v["id"], id);
        v
    }
    fn notify(&mut self, method: &str) {
        writeln!(self.stdin, "{}", json!({"jsonrpc": "2.0", "method": method})).unwrap();
    }
    /// Calls a tool; returns (isError, parsed envelope).
    fn tool(&mut self, name: &str, args: Value) -> (bool, Value) {
        let r = self.request("tools/call", json!({"name": name, "arguments": args}));
        let res = &r["result"];
        let text = res["content"][0]["text"].as_str().unwrap();
        (res["isError"] == true, serde_json::from_str(text).unwrap())
    }
}

fn http(port: u16, method: &str, path: &str, host: &str, token: Option<&str>, body: &str) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(t) = token {
        req.push_str(&format!("X-Ambar-Token: {t}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    s.write_all(req.as_bytes()).unwrap();
    let mut resp = String::new();
    s.read_to_string(&mut resp).unwrap();
    let status = resp.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    (status, resp)
}

#[test]
fn end_to_end() {
    let started = Instant::now();
    let env = Env::new("main");
    let root = env.root.clone();
    let port = free_port();

    // ── host: first run initialises, joins alice as admin and prints a JSON summary ──
    let data = root.join("server");
    let (host, summary) = env.host("alice", &data, port, &["--name", "Test", "--user", "alice"], Some(PASSWORD));
    assert_eq!(summary["ok"], true, "{summary}");
    assert_eq!(summary["data"]["created"], true);
    assert_eq!(summary["data"]["joined"]["user"], "alice");
    assert_eq!(summary["data"]["joined"]["role"], "admin");
    assert!(data.join("host.json").is_file());

    // ── invite → join ──
    let invite = env.ok("alice", &root, &["invite", "bob"]);
    let link = invite["link"].as_str().unwrap().to_string();
    assert!(link.starts_with("ambar://join/"));
    let joined = env.typed_ok("bob", &["join", &link, "--password-stdin"], &[PASSWORD]);
    assert_eq!(joined["user"], "bob");
    let users = env.ok("alice", &root, &["users"]);
    assert_eq!(users.as_array().unwrap().len(), 2);

    // ── create → submit ──
    let alice_ws = root.join("alice-game");
    std::fs::create_dir_all(alice_ws.join("Content")).unwrap();
    std::fs::write(alice_ws.join("Content/Hero.uasset"), b"\x00\x01binary v1").unwrap();
    std::fs::write(alice_ws.join("notes.txt"), "hello\n").unwrap();
    // An Unreal project, so .uasset files need a lock.
    std::fs::write(alice_ws.join("Game.uproject"), "{}\n").unwrap();
    let created = env.ok("alice", &alice_ws, &["create", "--name", "Game"]);
    assert_eq!(created["project"]["name"], "Game");
    assert_eq!(created["project"]["engine"], "unreal");
    let sub = env.ok("alice", &alice_ws, &["submit", "-m", "First import"]);
    assert_eq!(sub["change"], 1);
    // The three files plus the .ambarignore that `create` wrote.
    assert_eq!(sub["files"], 4);

    // ── clone ──
    let cloned = env.ok("bob", &root, &["clone", "Game", "bob-game"]);
    assert_eq!(cloned["synced_to"], 1);
    let bob_ws = root.join("bob-game");
    assert_eq!(std::fs::read(bob_ws.join("Content/Hero.uasset")).unwrap(), b"\x00\x01binary v1");
    assert!(std::fs::metadata(bob_ws.join("Content/Hero.uasset")).unwrap().permissions().readonly());
    let files = env.ok("bob", &bob_ws, &["files", "hero"]);
    assert_eq!(files["total"], 1, "{files}");
    assert_eq!(files["files"][0]["path"], "Content/Hero.uasset");

    // ── alice checks out; bob is denied with `locked` ──
    // Paths are relative to the current folder, from a subfolder too.
    env.ok("alice", &alice_ws.join("Content"), &["edit", "Hero.uasset"]);
    let (code, denied) = env.json("bob", &bob_ws, &["checkout", "Content/Hero.uasset"]);
    assert_eq!(code, 1, "{denied}");
    assert_eq!(denied["error"]["code"], "locked", "{denied}");
    assert_eq!(denied["error"]["paths"][0]["path"], "Content/Hero.uasset");

    // ── alice submits a new version; bob syncs it ──
    std::fs::write(alice_ws.join("Content/Hero.uasset"), b"\x00\x01binary v2").unwrap();
    let sub = env.ok("alice", &alice_ws, &["commit", "-m", "Better hero"]);
    assert_eq!(sub["change"], 2);
    let synced = env.ok("bob", &bob_ws, &["sync"]);
    assert_eq!(synced["synced_to"], 2);
    assert_eq!(std::fs::read(bob_ws.join("Content/Hero.uasset")).unwrap(), b"\x00\x01binary v2");

    // Usage errors are JSON too, with exit code 2.
    let (code, usage) = env.json("bob", &bob_ws, &["submit"]);
    assert_eq!(code, 2);
    assert_eq!(usage["error"]["code"], "invalid");

    // ── MCP over stdio as bob ──
    let mut child = env.cmd("bob", &bob_ws).arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut mcp = Mcp { _proc: Proc(child), stdin, rx, next_id: 0 };
    let init = mcp.request(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "e2e-agent", "version": "1"}}),
    );
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert!(init["result"]["instructions"].as_str().unwrap().contains("ambar_checkout"));
    mcp.notify("notifications/initialized");
    let tools = mcp.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"ambar_status") && names.contains(&"ambar_submit"));
    let (err, status) = mcp.tool("ambar_status", json!({}));
    assert!(!err, "{status}");
    assert_eq!(status["data"]["synced_to"], 2);
    let (err, co) = mcp.tool("ambar_checkout", json!({"paths": ["Content/Hero.uasset"]}));
    assert!(!err, "{co}");
    let (err, found) = mcp.tool("ambar_files", json!({"filter": "Hero"}));
    assert!(!err, "{found}");
    assert_eq!(found["data"]["files"][0]["locked_by"], "you", "{found}");
    let hero = bob_ws.join("Content/Hero.uasset");
    assert!(!std::fs::metadata(&hero).unwrap().permissions().readonly());
    std::fs::write(&hero, b"\x00\x01binary v3 by agent").unwrap();
    let (err, sub) = mcp.tool("ambar_submit", json!({"message": "Agent tweak"}));
    assert!(!err, "{sub}");
    assert_eq!(sub["data"]["change"], 3);
    let (err, bad) = mcp.tool("ambar_resolve", json!({"paths": ["notes.txt"], "using": "sideways"}));
    assert!(err);
    assert_eq!(bad["ok"], false);
    drop(mcp);
    let hist = env.ok("alice", &alice_ws, &["log"]);
    assert_eq!(hist[0]["change"], 3);
    assert_eq!(hist[0]["agent"], "e2e-agent");

    // ── GUI backend: token, Host and Origin checks ──
    let mut ui = Proc(env.cmd("alice", &root).args(["ui", "--no-browser"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap());
    let line = first_line(&mut ui.0, Duration::from_secs(20));
    let url = line.split_whitespace().find(|w| w.starts_with("http://")).expect("URL line").to_string();
    let rest = url.trim_start_matches("http://127.0.0.1:");
    let ui_port: u16 = rest.split('/').next().unwrap().parse().unwrap();
    let token = url.split("#token=").nth(1).unwrap().trim().to_string();
    let host_ok = format!("127.0.0.1:{ui_port}");
    let body = json!({"op": "status", "dir": alice_ws}).to_string();
    let (st, _) = http(ui_port, "POST", "/api/op", &host_ok, None, &body);
    assert_eq!(st, 401, "missing token must be rejected");
    let (st, _) = http(ui_port, "POST", "/api/op", &format!("evil.example:{ui_port}"), Some(&token), &body);
    assert_eq!(st, 403, "wrong Host must be rejected");
    let (st, _) = http(ui_port, "POST", "/api/op", &host_ok, Some("wrong"), &body);
    assert_eq!(st, 401);
    let (st, resp) = http(ui_port, "POST", "/api/op", &host_ok, Some(&token), &body);
    assert_eq!(st, 200, "{resp}");
    assert!(resp.contains("\"ok\":true"), "{resp}");
    assert!(resp.to_ascii_lowercase().contains("content-security-policy"));
    let outside = json!({"path": root.join("home-alice")}).to_string();
    let (st, resp) = http(ui_port, "POST", "/api/open", &host_ok, Some(&token), &outside);
    assert!(st == 200 && resp.contains("\"ok\":false"), "reveal outside workspaces must be refused: {resp}");
    let (st, page) = http(ui_port, "GET", "/", &host_ok, None, "");
    assert_eq!(st, 200);
    assert!(page.contains("<html") || page.contains("<!DOCTYPE") || page.contains("<!doctype"));
    let (st, _) = http(ui_port, "GET", "/api/file?dir=x&path=notes.txt", &host_ok, Some(&token), "");
    assert_eq!(st, 415, "only images are previewed");
    drop(ui);
    drop(host);

    assert!(started.elapsed() < Duration::from_secs(60), "took {:?}", started.elapsed());
}

/// DESIGN §12 from the outside: every step a separate process, two computers per person.
/// A second host (or a new version beside an old one that still runs) must find out before it has
/// changed anything.
#[test]
fn one_host_per_data_directory() {
    let env = Env::new("onehost");
    let (data, port) = (env.root.join("server"), free_port());
    let files = || ["host.json", "host-state.json", "server.json"].map(|f| std::fs::read(data.join(f)).ok());
    let (host, summary) = env.host("alice", &data, port, &["--user", "alice"], Some(PASSWORD));
    assert_eq!(summary["ok"], true, "{summary}");
    // Its own port, or one that is free, and new settings: refused all the same.
    let before = files();
    assert!(before.iter().all(Option::is_some));
    for (port, args) in [(port, &[][..]), (free_port(), &["--name", "Renamed", "--public"][..])] {
        let (mut second, v) = env.host("bob", &data, port, args, None);
        assert_eq!(v["error"]["code"], "already_hosting", "{v}");
        assert!(!second.0.wait().unwrap().success());
        assert_eq!(files(), before);
    }
    assert!(!env.home("bob").join("hosting.json").exists());
    env.ok("alice", &env.root, &["users"]);

    // The lock goes with the process, however it ended. A killed host leaves its state file behind.
    drop(host);
    let (_host, summary) = env.host("alice", &data, port, &[], None);
    assert_eq!(summary["ok"], true, "{summary}");
}

/// A port in use is found out before a server is created, or an existing one is changed.
#[test]
fn a_taken_port_changes_nothing() {
    let env = Env::new("port");
    let data = env.root.join("server");
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let busy = taken.local_addr().unwrap().port();
    let refused = |password| {
        let v = env.host("alice", &data, busy, &["--user", "alice", "--name", "Other"], password).1;
        assert_eq!(v["error"]["code"], "already_exists", "{v}");
        assert!(v["error"]["message"].as_str().unwrap().starts_with(&format!("Port {busy} ")), "{v}");
    };
    refused(Some(PASSWORD));
    assert!(!data.exists());
    drop(env.host("alice", &data, free_port(), &["--user", "alice"], Some(PASSWORD)));
    let before = std::fs::read(data.join("host.json")).unwrap();
    refused(None);
    assert_eq!(std::fs::read(data.join("host.json")).unwrap(), before);
}

/// What a host does by itself (DESIGN §6), set up with commands beside it while it runs.
#[test]
fn a_host_announces_submits_and_backs_up() {
    let env = Env::new("byitself");
    let root = env.root.clone();
    let (data, port) = (root.join("server"), free_port());
    let start = |log: &str, args: &[&str]| {
        let mut c = env.cmd("alice", &root);
        c.args(["--json", "host", "--port", &port.to_string(), "--address", "127.0.0.1", "--data"]).arg(&data).args(args);
        c.env("AMBAR_TEST_PACE_MS", "100").env("AMBAR_LOG", "trace");
        let log = std::fs::File::create(root.join(log)).unwrap();
        let mut p = Proc(c.stdout(Stdio::piped()).stderr(log).spawn().unwrap());
        let line = first_line(&mut p.0, Duration::from_secs(30));
        assert!(line.contains("\"ok\":true"), "{line}");
        p
    };
    let settings = || serde_json::from_slice::<Value>(&std::fs::read(data.join("host.json")).unwrap()).unwrap();
    let until = |what: &dyn Fn(&Value) -> bool| {
        let started = Instant::now();
        // Half a file is possible only for the one `change` below writes.
        while !std::fs::read(data.join("host.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).is_some_and(|v| what(&v)) {
            assert!(started.elapsed() < Duration::from_secs(30), "{}", settings()["daily_backup"]);
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let made_long_ago = || {
        let mut v = settings();
        v["daily_backup"]["last"] = json!(5);
        v["daily_backup"]["tried"] = json!(null);
        std::fs::write(data.join("host.json"), v.to_string()).unwrap();
    };

    assert_eq!(env.code("alice", &["discord"]), "not_found", "no server here yet");
    drop(env.host("alice", &data, port, &["--user", "alice"], Some(PASSWORD)));
    let host = start("host-1.log", &[]);
    assert_eq!(env.ok("alice", &root, &["discord"]), json!({"on": false, "lang": null, "error": null}));

    // ── Discord ──
    let hook = webhook::Webhook::start(|_| (204, String::new()));
    // Without a terminal nobody can be asked, and nothing is posted.
    assert_eq!(env.code("alice", &["discord", "connect"]), "invalid");
    let elsewhere = hook.url.replace("http://127.0.0.1", "https://discord.com.evil.example");
    let (code, v) = env.typed("alice", &["discord", "connect", "--webhook-stdin"], &[&elsewhere]);
    assert!(code == 1 && v["error"]["code"] == "invalid" && !v.to_string().contains(webhook::TOKEN), "{v}");
    assert!(hook.seen().is_empty());
    let v = env.typed_ok("alice", &["discord", "connect", "--lang", "tr", "--webhook-stdin"], &[&hook.url]);
    assert_eq!(v, json!({"on": true, "lang": "tr", "error": null}));
    let ws = root.join("island");
    std::fs::create_dir(&ws).unwrap();
    std::fs::write(ws.join("a.txt"), "a").unwrap();
    env.ok("alice", &ws, &["create", "--name", "Island"]);
    env.ok("alice", &ws, &["submit", "-m", "First *import*"]);
    let seen = hook.wait(2);
    assert_eq!((webhook::title(&seen[0]), webhook::title(&seen[1])), ("Ambar bağlandı", "alice, Island projesine gönderdi"));
    assert_eq!(seen[1]["embeds"][0]["description"], "First \\*import\\*\n\n2 dosya: .ambarignore, a.txt");

    // ── the daily backup ──
    let to = root.join("disk").join("backup");
    let v = env.ok("alice", &root, &["backup", "--to", to.to_str().unwrap(), "--daily"]);
    assert_eq!((v["daily"]["to"].as_str(), v["daily"]["error"].is_null()), (Some(to.to_str().unwrap()), true), "{v}");
    std::fs::write(ws.join("b.txt"), "b").unwrap();
    env.ok("alice", &ws, &["submit", "-m", "second"]);
    hook.wait(3);
    let chunks = |dir: &Path| env.ok("alice", &root, &["verify", "--data", dir.to_str().unwrap()])["chunks"].as_u64().unwrap();
    assert!(chunks(&to) < chunks(&data));
    made_long_ago();
    until(&|v| v["daily_backup"]["last"].as_i64() > Some(5));
    assert_eq!(chunks(&to), chunks(&data));

    // The disk is unplugged: nothing appears in its place, and the reason can be read.
    std::fs::rename(root.join("disk"), root.join("unplugged")).unwrap();
    made_long_ago();
    until(&|v| v["daily_backup"]["error"]["code"] == "not_found");
    assert!(!root.join("disk").exists());
    std::fs::rename(root.join("unplugged"), root.join("disk")).unwrap();

    // ── another start keeps all of it, and announces nothing again ──
    drop(host);
    let before = settings();
    let host = start("host-2.log", &["--name", "Renamed"]);
    let now = settings();
    assert_eq!(now["name"], "Renamed");
    assert_eq!((&now["discord"], &now["daily_backup"]["to"]), (&before["discord"], &before["daily_backup"]["to"]));
    let out = env.cmd("alice", &root).args(["discord", "test"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success() && text.contains("test message") && text.contains("Turkish"), "{text}");
    let titles: Vec<String> = hook.wait(4).iter().map(|m| webhook::title(m).to_string()).collect();
    assert_eq!(titles[2..], ["alice, Island projesine gönderdi", "Ambar'dan deneme mesajı"]);

    assert_eq!(env.ok("alice", &root, &["backup", "--stop-daily"]), json!({"daily": null}));
    assert_eq!(env.ok("alice", &root, &["discord", "off"])["on"], false);
    env.ok("alice", &root, &["doctor"]);
    drop(host);
    assert!(settings()["daily_backup"].is_null() && settings()["discord"].is_null());
    for log in ["host-1.log", "host-2.log"] {
        let log = std::fs::read_to_string(root.join(log)).unwrap();
        assert!(!log.is_empty() && !log.contains(webhook::TOKEN), "{log}");
    }
}

/// Without the list of joined servers the host cannot know whether this computer has a session already.
#[test]
fn an_unreadable_configuration_makes_no_new_session() {
    let env = Env::new("unreadable");
    let (data, port) = (env.root.join("server"), free_port());
    drop(env.host("alice", &data, port, &["--user", "alice"], Some(PASSWORD)));
    let config = env.home("alice").join("config.json");
    let good = std::fs::read(&config).unwrap();
    std::fs::write(&config, b"{ half").unwrap();
    let (_host, summary) = env.host("alice", &data, port, &[], None);
    assert!(summary["ok"] == true && summary["data"]["joined"].is_null(), "{summary}");
    assert_eq!(env.code("alice", &["users"]), "corrupt");
    std::fs::write(&config, good).unwrap();
    assert_eq!(env.ok("alice", &env.root, &["devices"]).as_array().unwrap().len(), 1);
}

#[test]
fn accounts() {
    let env = Env::new("accounts");
    let root = env.root.clone();
    let (data, port) = (root.join("server"), free_port());
    let (first, second) = ("a first password", "a second password");

    // No password, no server: nothing is left behind.
    let refused = |pw: Option<&str>| env.host("alice", &data, port, &["--user", "alice"], pw).1["error"]["code"].clone();
    assert_eq!(refused(None), "password_required");
    assert_eq!(refused(Some("alice")), "invalid");
    assert_eq!(refused(Some("")), "password_required");
    assert!(!data.exists());
    let (host, summary) = env.host("alice", &data, port, &["--user", "alice"], Some(first));
    assert_eq!(summary["data"]["joined"]["user"], "alice", "{summary}");
    drop(host);
    // From the second start on there is nothing to ask.
    let (host, summary) = env.host("alice", &data, port, &[], None);
    assert!(summary["ok"] == true && summary["data"]["joined"].is_null(), "{summary}");

    // Alice's laptop: the server link and her password.
    let link = env.ok("alice", &root, &["server-link"])["link"].as_str().unwrap().to_string();
    assert!(link.starts_with("ambar://server/"));
    assert_eq!(env.code("laptop", &["login"]), "not_found");
    assert_eq!(env.code("laptop", &["login", &link, "--user", "alice"]), "password_required", "nobody to ask");
    let (code, v) = env.typed("laptop", &["login", &link, "--user", "alice", "--password-stdin"], &["not this one"]);
    assert!(code == 1 && v["error"]["code"] == "bad_login", "{v}");
    let entry = env.typed_ok("laptop", &["login", &link, "--user", "Alice", "--password-stdin"], &[first]);
    assert!(entry["user"] == "alice" && entry["role"] == "admin", "{entry}");

    // Bob joins; a refused password does not use up the invite. He sees who is there, but changes nothing.
    let invite = |args: &[&str]| env.ok("laptop", &root, args)["link"].as_str().unwrap().to_string();
    let inv = invite(&["invite", "bob"]);
    assert_eq!(env.code("bob", &["join", &inv]), "password_required");
    assert_eq!(env.typed("bob", &["join", &inv, "--password-stdin"], &["12345678"]).1["error"]["code"], "invalid");
    env.typed_ok("bob", &["join", &inv, "--password-stdin"], &[first]);
    assert_eq!(env.code("eve", &["join", &inv]), "unauthorized");
    assert_eq!(env.ok("bob", &root, &["users"]).as_array().unwrap().len(), 2);
    assert_eq!(env.code("bob", &["role", "bob", "admin"]), "forbidden");
    assert_eq!(env.code("bob", &["devices", "--all"]), "forbidden");

    // Out and in again, without a link or a name.
    env.ok("bob", &root, &["logout"]);
    let (_, v) = env.json("bob", &root, &["users"]);
    assert!(v["error"]["code"] == "unauthorized" && v["error"]["hint"].as_str().unwrap().contains("ambar login"), "{v}");
    env.typed_ok("bob", &["login", "--password-stdin", "--no-remember"], &[first]);
    let me = env.ok("bob", &root, &["account"]);
    assert!(me["user"]["name"] == "bob" && me["user"]["password_set"] == true && me["server"]["user"] == "bob", "{me}");

    // Forgotten, and joined again with a new invite.
    env.ok("bob", &root, &["logout", "--forget"]);
    assert_eq!(env.code("bob", &["account"]), "not_found");
    env.typed_ok("bob", &["join", &invite(&["invite", "bob"]), "--password-stdin"], &[first]);

    // A new password: the old one no longer works, and Alice's other computer is out.
    let change = |old: &str, new: &str| env.typed("alice", &["password", "--password-stdin"], &[old, new]).1;
    assert_eq!(change("not this one", second)["error"]["code"], "bad_login");
    assert_eq!(change(first, second)["ok"], true);
    assert_eq!(env.code("laptop", &["account"]), "unauthorized");
    assert_eq!(env.typed("laptop", &["login", "--password-stdin"], &[first]).1["error"]["code"], "bad_login");
    env.typed_ok("laptop", &["login", "--password-stdin"], &[second]);

    // Devices: hers are two, and one of them can end the other.
    let list = env.ok("alice", &root, &["devices"]);
    let other = list.as_array().unwrap().iter().find(|s| s["current"] == false).unwrap()["id"].as_str().unwrap().to_string();
    assert_eq!(list.as_array().unwrap().len(), 2, "{list}");
    assert_eq!(env.ok("alice", &root, &["devices", "--all"]).as_array().unwrap().len(), 3);
    env.ok("alice", &root, &["devices", "--end", &other]);
    assert_eq!(env.code("laptop", &["account"]), "unauthorized");

    // Bob forgot his: an invite for the account does not help, a reset link does and ends his session.
    let invite = |args: &[&str]| env.ok("alice", &root, args)["link"].as_str().unwrap().to_string();
    let inv = invite(&["invite", "bob"]);
    assert_eq!(env.typed("phone", &["join", &inv, "--password-stdin"], &[second]).1["error"]["code"], "bad_login");
    env.typed_ok("phone", &["join", &invite(&["invite", "bob", "--reset"]), "--password-stdin"], &[second]);
    assert_eq!(env.code("bob", &["account"]), "unauthorized");
    env.typed_ok("bob", &["login", "--password-stdin"], &[second]);

    // Roles, and the admin that stays.
    assert_eq!(env.code("alice", &["role", "alice", "member"]), "invalid");
    assert_eq!(env.ok("alice", &root, &["role", "bob", "viewer"])["role"], "viewer");
    assert_eq!(env.ok("bob", &root, &["account"])["server"]["role"], "viewer");

    // Alice forgot hers too: she has the data directory, and the server keeps running.
    let dir = data.to_str().unwrap();
    env.typed_ok("alice", &["password", "reset", "Alice", "--data", dir, "--password-stdin"], &[first]);
    assert_eq!(env.code("alice", &["account"]), "unauthorized");
    env.typed_ok("alice", &["login", "--password-stdin"], &[first]);
    assert_eq!(
        env.typed("alice", &["password", "reset", "nobody", "--data", dir, "--password-stdin"], &[first]).1["error"]["code"],
        "not_found"
    );
    assert_eq!(env.code("alice", &["password", "reset", "alice", "--data", root.join("empty").to_str().unwrap()]), "not_found");

    env.ok("alice", &root, &["revoke", "bob"]);
    assert_eq!(env.code("bob", &["account"]), "unauthorized");
    assert_eq!(env.typed("bob", &["login", "--password-stdin"], &[second]).1["error"]["code"], "bad_login");

    // Nothing secret in any file but the database.
    drop(host);
    for e in std::fs::read_dir(env.home("alice")).unwrap().chain(std::fs::read_dir(&data).unwrap()).flatten() {
        if e.path().is_file() {
            let text = String::from_utf8_lossy(&std::fs::read(e.path()).unwrap()).into_owned();
            assert!(!text.contains(first) && !text.contains(second), "{}", e.path().display());
        }
    }
}

#[test]
fn ai_setup_is_idempotent() {
    let env = Env::new("ai");
    let dir = env.root.join("proj");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("AGENTS.md"), "# House rules\n").unwrap();
    let first = env.ok("alice", &dir, &["ai", "setup"]);
    assert_eq!(first["written"].as_array().unwrap().len(), 3, "{first}");
    let second = env.ok("alice", &dir, &["ai", "setup"]);
    assert!(second["written"].as_array().unwrap().is_empty(), "{second}");
    let agents = std::fs::read_to_string(dir.join("AGENTS.md")).unwrap();
    assert!(agents.starts_with("# House rules\n") && agents.matches("<!-- ambar:start -->").count() == 1);
}

#[test]
fn json_usage_errors_and_exit_codes() {
    let env = Env::new("usage");
    let (code, v) = env.json("x", &env.root, &["no-such-command"]);
    assert_eq!(code, 2);
    assert_eq!(v["ok"], false);
    let (code, v) = env.json("x", &env.root, &["status"]);
    assert_eq!(code, 1);
    assert_eq!(v["error"]["code"], "not_a_workspace", "{v}");
}

fn body_json(resp: &str) -> Value {
    let body = resp.split("\r\n\r\n").nth(1).unwrap_or_default();
    serde_json::from_str(body).unwrap_or_else(|e| panic!("not JSON ({e}): {resp}"))
}

/// Starts `ambar ui` and returns (process, port, token, first line).
fn start_ui(env: &Env, user: &str) -> (Proc, u16, String, String) {
    let mut ui = Proc(env.cmd(user, &env.root).args(["ui", "--no-browser"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap());
    let line = first_line(&mut ui.0, Duration::from_secs(30));
    let url = line.split_whitespace().find(|w| w.starts_with("http://")).expect("URL line").to_string();
    let port: u16 = url.trim_start_matches("http://127.0.0.1:").split('/').next().unwrap().parse().unwrap();
    let token = url.split("#token=").nth(1).unwrap().trim().to_string();
    (ui, port, token, line)
}

#[test]
fn gui_hosting_invites_and_resume() {
    let env = Env::new("gui-host");
    let data = env.root.join("server");
    let server_port = free_port();
    let (ui, port, token, _) = start_ui(&env, "carol");
    let host = format!("127.0.0.1:{port}");
    let api = |method: &str, path: &str, body: Value| {
        let (st, resp) = http(port, method, path, &host, Some(&token), &body.to_string());
        assert_eq!(st, 200, "{path}: {resp}");
        body_json(&resp)
    };

    // Host from the app, Tailscale mode, no Tailscale here: nobody else could connect.
    // Two clicks at once start one server: the second waits and finds it running.
    let req = json!({"data": data, "name": "Studio", "user": "carol", "mode": "tailscale", "port": server_port, "password": PASSWORD})
        .to_string();
    let clicks: Vec<_> = (0..2)
        .map(|_| {
            let (req, host) = (req.clone(), host.clone());
            let token = token.clone();
            std::thread::spawn(move || http(port, "POST", "/api/host", &host, Some(&token), &req))
        })
        .collect();
    for c in clicks {
        let (st, resp) = c.join().unwrap();
        assert_eq!(st, 200, "{resp}");
        let r = body_json(&resp);
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["data"]["user"], "carol");
        assert_eq!(r["data"]["role"], "admin");
    }

    // The invite is refused before a code is made, with a code the app acts on.
    let (code, v) = env.json("carol", &env.root, &["invite", "dave"]);
    assert_eq!(code, 1, "{v}");
    assert_eq!(v["error"]["code"], "no_address", "{v}");
    assert!(v["error"]["hint"].as_str().unwrap().contains("--lan"));

    // Changing the settings through /api/host applies at once (an extra address: no real LAN bind in tests).
    let r = api("POST", "/api/host", json!({"extra": ["127.0.0.1"]}));
    assert_eq!(r["ok"], true, "{r}");
    let hosting = api("GET", "/api/hosting", json!(null));
    assert_eq!(hosting["data"]["running"], true, "{hosting}");
    assert_eq!(hosting["data"]["in_app"], true);
    assert_eq!(hosting["data"]["addresses"][0], "127.0.0.1");
    assert_eq!(hosting["data"]["backup_due"], true);
    assert_eq!(hosting["data"]["mode"], "tailscale");
    let invite = env.ok("carol", &env.root, &["invite", "dave"]);
    assert!(invite["link"].as_str().unwrap().starts_with("ambar://join/"));
    let cfg: Value = serde_json::from_slice(&std::fs::read(data.join("host.json")).unwrap()).unwrap();
    assert_eq!(cfg["gui"], true);
    assert_eq!(cfg["extra"][0], "127.0.0.1");

    // A backup is remembered for the reminder.
    let backup_to = env.root.join("backup");
    let r = api("POST", "/api/op", json!({"op": "backup", "args": {"to": backup_to, "data": data}}));
    assert_eq!(r["ok"], true, "{r}");
    let hosting = api("GET", "/api/hosting", json!(null));
    assert_eq!(hosting["data"]["backup_due"], false, "{hosting}");
    assert!(hosting["data"]["last_backup"].as_i64().unwrap() > 0);

    // An older version that still runs the server: the app says so, with a code it can act on.
    drop(ui);
    let running = ambar_server::DataLock::take(&data).unwrap();
    let (ui, port1, token1, _) = start_ui(&env, "carol");
    let (_, resp) = http(port1, "GET", "/api/start", &format!("127.0.0.1:{port1}"), Some(&token1), "");
    let start = body_json(&resp);
    assert!(start["hosting"].is_null() && start["hosting_error"]["code"] == "already_hosting", "{start}");
    drop((ui, running));

    // Closing the app stops the server; opening it again starts it again.
    let (_ui, port2, token2, line) = start_ui(&env, "carol");
    assert!(line.contains("server is running"), "{line}");
    let host2 = format!("127.0.0.1:{port2}");
    let (st, resp) = http(port2, "GET", "/api/start", &host2, Some(&token2), "");
    assert_eq!(st, 200);
    let start = body_json(&resp);
    assert_eq!(start["hosting"]["in_app"], true, "{start}");
    assert_eq!(start["hosting"]["port"], server_port);
    let invite = env.ok("carol", &env.root, &["invite", "erin"]);
    assert!(invite["link"].as_str().unwrap().starts_with("ambar://join/"));
}

/// A user joined to two servers: account ops go to the server of the workspace they run in, and
/// elsewhere ask which one. Also: the app recognises a host run by another process, and previews
/// old revisions and refuses links.
#[test]
fn two_servers_and_previews() {
    let env = Env::new("two");
    let root = env.root.clone();
    let spawn_host = |user: &str, name: &str, port: u16| {
        let (p, v) = env.host(user, &root.join(format!("data-{name}")), port, &["--name", name, "--user", user], Some(PASSWORD));
        assert_eq!(v["ok"], true, "{v}");
        (p, v["data"]["joined"]["server_id"].as_str().unwrap().to_string())
    };
    let (_one, id_one) = spawn_host("alice", "one", free_port());
    let (_two, id_two) = spawn_host("bob", "two", free_port());
    let link = env.ok("bob", &root, &["invite", "alice", "--role", "admin"])["link"].as_str().unwrap().to_string();
    env.typed_ok("alice", &["join", &link, "--password-stdin"], &[PASSWORD]);

    let ws_one = root.join("ws-one");
    let ws_two = root.join("ws-two");
    for (ws, id) in [(&ws_one, &id_one), (&ws_two, &id_two)] {
        std::fs::create_dir_all(ws).unwrap();
        std::fs::write(ws.join("pic.png"), b"fakepng v1").unwrap();
        env.ok("alice", ws, &["create", "--server", id]);
        env.ok("alice", ws, &["submit", "-m", "first"]);
    }
    let names = |v: &Value| {
        let mut n: Vec<String> = v.as_array().unwrap().iter().map(|u| u["name"].as_str().unwrap().to_string()).collect();
        n.sort();
        n
    };
    assert_eq!(names(&env.ok("alice", &ws_one, &["users"])), ["alice"]);
    assert_eq!(names(&env.ok("alice", &ws_two, &["users"])), ["alice", "bob"]);
    let (code, v) = env.json("alice", &root, &["users"]);
    assert_eq!(code, 1, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("several servers"), "{v}");
    assert_eq!(names(&env.ok("alice", &root, &["users", "--server", &id_two])), ["alice", "bob"]);

    // The app: the server alice hosts runs in another process, recognised by its identity.
    let (_ui, port, token, _) = start_ui(&env, "alice");
    let host = format!("127.0.0.1:{port}");
    let (st, resp) = http(port, "GET", "/api/start", &host, Some(&token), "");
    assert_eq!(st, 200, "{resp}");
    let start = body_json(&resp);
    assert_eq!(start["hosting"]["in_app"], false, "{start}");
    assert_eq!(start["hosting"]["server_id"], id_one.as_str());
    assert_eq!(start["hosting"]["other_version"], false, "{start}");
    // Early versions did not write theirs: the page asks for that Ambar to be quit.
    let state = root.join("data-one").join("host-state.json");
    let mut old: Value = serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    old.as_object_mut().unwrap().remove("version").expect("written");
    std::fs::write(&state, old.to_string()).unwrap();
    let (_, resp) = http(port, "GET", "/api/start", &host, Some(&token), "");
    assert_eq!(body_json(&resp)["hosting"]["other_version"], true, "{resp}");
    // The browser's one-time code is not needed for the session endpoint itself, and a wrong one fails.
    let (st, _) = http(port, "POST", "/api/session", &host, None, &json!({"code": "nope"}).to_string());
    assert_eq!(st, 401);

    // Previews: an old revision (size checked first), the working copy, and no links.
    let pic = ws_one.join("pic.png");
    let mut perm = std::fs::metadata(&pic).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perm.set_readonly(false);
    std::fs::set_permissions(&pic, perm).unwrap();
    std::fs::write(ws_one.join("pic.png"), b"fakepng v2 local").unwrap();
    let q = |path: &str, change: Option<u64>| {
        let dir = ws_one.to_string_lossy().replace('\\', "/");
        let mut u = format!("/api/file?dir={}&path={path}", dir.replace(':', "%3A").replace(' ', "%20"));
        if let Some(c) = change {
            u.push_str(&format!("&change={c}"));
        }
        http(port, "GET", &u, &host, Some(&token), "")
    };
    let (st, resp) = q("pic.png", Some(1));
    assert_eq!(st, 200, "{resp}");
    assert!(resp.ends_with("\r\n\r\nfakepng v1"), "{resp}");
    let (st, resp) = q("pic.png", None);
    assert_eq!(st, 200, "{resp}");
    assert!(resp.ends_with("\r\n\r\nfakepng v2 local"), "{resp}");
    let outside = root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.png"), b"fakepng secret").unwrap();
    if make_dir_link(&outside, &ws_one.join("linked")) {
        let (st, resp) = q("linked/secret.png", None);
        assert_eq!(st, 403, "{resp}");
    }
}

fn make_dir_link(target: &Path, link: &Path) -> bool {
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(target, link).is_ok() {
            return true;
        }
        let cmd = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe");
        Command::new(cmd).args(["/C", "mklink", "/J"]).arg(link).arg(target).output().is_ok_and(|o| o.status.success())
    }
    #[cfg(not(windows))]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
}
