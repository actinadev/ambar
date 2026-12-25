//! The app around the GUI (DESIGN §13), without opening a window: its local API, links and thumbnails.
//! The installation is tested in `setup.rs`, in scratch places only: nothing here may run `setup`.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const EXE: &str = env!("CARGO_BIN_EXE_ambar");
const LINK: &str = "ambar://join/eyJhIjpbIjEyNy4wLjAuMSJdfQ";

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let d = std::env::temp_dir().join(format!("ambar-app-{name}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        Scratch(d)
    }
    fn cmd(&self) -> Command {
        let mut c = Command::new(EXE);
        c.env("AMBAR_HOME", self.0.join("home"))
            .env("AMBAR_NO_BROWSER", "1")
            .env("AMBAR_NO_TAILSCALE", "1")
            .env("AMBAR_SETUP_TEST", self.0.join("ambarsetup"))
            .env("NO_COLOR", "1")
            .env_remove("AMBAR_AGENT")
            .current_dir(&self.0)
            .stdin(Stdio::null());
        c
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

/// Ends the child with the test, also on panic.
struct Proc(Child);

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct App {
    child: Proc,
    port: u16,
    token: String,
}

impl App {
    fn start(cmd: &mut Command) -> App {
        let mut child = Proc(cmd.stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap());
        let mut out = BufReader::new(child.0.stdout.take().unwrap());
        let mut line = String::new();
        while !line.contains("#token=") {
            line.clear();
            assert!(out.read_line(&mut line).unwrap() > 0, "it ended without an address");
        }
        std::thread::spawn(move || std::io::copy(&mut out, &mut std::io::sink()));
        let url = line.split_whitespace().find(|w| w.starts_with("http://")).unwrap();
        let (address, token) = url.split_once("/#token=").unwrap();
        App { child, port: address.rsplit(':').next().unwrap().parse().unwrap(), token: token.into() }
    }

    fn raw(&self, method: &str, path: &str, headers: &str, body: &str) -> (u16, String, Vec<u8>) {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        // An update starts a program nobody has seen before, which a virus scanner looks at first.
        s.set_read_timeout(Some(Duration::from_secs(180))).unwrap();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{headers}\r\n{body}",
            self.port,
            body.len()
        );
        s.write_all(request.as_bytes()).unwrap();
        let mut b = Vec::new();
        s.read_to_end(&mut b).unwrap();
        let split = b.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&b[..split]).to_lowercase();
        (head.split_whitespace().nth(1).unwrap().parse().unwrap(), head, b[split + 4..].to_vec())
    }

    fn call(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let body = if body.is_null() { String::new() } else { body.to_string() };
        let (status, _, b) = self.raw(method, path, &format!("X-Ambar-Token: {}\r\n", self.token), &body);
        (status, serde_json::from_slice(&b).unwrap_or_else(|_| json!(String::from_utf8_lossy(&b))))
    }

    fn wait(&mut self, limit: Duration) -> Option<i32> {
        let start = Instant::now();
        while start.elapsed() < limit {
            if let Some(s) = self.child.0.try_wait().unwrap() {
                return s.code();
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        None
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

#[test]
fn local_api_of_the_app() {
    let s = Scratch::new("api");
    // What follows a link (here an injected option) is ignored.
    let mut app = App::start(s.cmd().args([LINK, "--help"]));
    let (st, v) = app.call("GET", "/api/app", Value::Null);
    assert_eq!(st, 200);
    assert_eq!((&v["window"], &v["hosting"], &v["installed"]), (&json!(false), &json!(false), &json!(false)), "{v}");
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(v["link"], LINK);
    // Handed over once.
    assert_eq!(app.call("POST", "/api/app/link", json!({})).1["link"], LINK);
    assert_eq!(app.call("POST", "/api/app/link", json!({})).1["link"], Value::Null);

    for path in ["/api/app", "/api/thumb?dir=x&path=y.png"] {
        assert_eq!(app.raw("GET", path, "", "").0, 401, "{path}");
    }
    for path in ["/api/app/link", "/api/app/external", "/api/app/notify", "/api/app/update", "/api/app/quit", "/api/app/focus"] {
        assert_eq!(app.raw("POST", path, "", "{}").0, 401, "{path}");
    }
    // The page's token does not open the door for second starts, and there is none in this mode.
    assert_eq!(app.call("POST", "/api/app/focus", json!({})).0, 401);
    assert_eq!(app.raw("POST", "/api/app/focus", "X-Ambar-Instance: \r\n", "{}").0, 401);

    let (_, v) = app.call("POST", "/api/app/external", json!({"url": "https://tailscale.com/download"}));
    assert_eq!(v["ok"], true, "{v}");
    let (_, v) = app.call("POST", "/api/app/external", json!({"url": "https://tailscale.com.example/"}));
    assert_eq!(v["error"]["code"], "forbidden", "{v}");
    let (_, v) = app.call("POST", "/api/app/notify", json!({"title": "x", "body": "y"}));
    assert_eq!(v, json!({"ok": true, "data": {"shown": false}}));

    let (_, v) = app.call("POST", "/api/app/quit", json!({}));
    assert_eq!(v["ok"], true);
    assert_eq!(app.wait(Duration::from_secs(20)), Some(0));

    // A link the app may not act on is dropped.
    let app = App::start(s.cmd().arg("ambar://open/C:/Windows"));
    assert_eq!(app.call("GET", "/api/app", Value::Null).1["link"], Value::Null);
}

/// One app per home, seen through the browser fallback: a second start hands over its link and ends.
/// (Debug builds only: they write the address to a file instead of opening a browser.)
#[cfg(debug_assertions)]
#[test]
fn a_second_start_finds_the_first() {
    let s = Scratch::new("single");
    let opened = s.0.join("opened.txt");
    let cmd = || {
        let mut c = s.cmd();
        c.env_remove("AMBAR_NO_BROWSER").env("AMBAR_NO_WEBVIEW", "1").env("AMBAR_TEST_BROWSER", &opened);
        c
    };
    let urls = || std::fs::read_to_string(&opened).unwrap_or_default().lines().map(String::from).collect::<Vec<_>>();
    let start = Instant::now();
    let app = App::start(&mut cmd());
    while urls().is_empty() && start.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let first = urls();
    assert!(first[0].starts_with(&format!("http://127.0.0.1:{}/#code=", app.port)), "{first:?}");
    assert!(!first[0].contains(&app.token), "the key is never on a command line");

    let out = cmd().arg(LINK).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).contains("open already"));
    assert_eq!(urls().len(), 2, "brought up again");
    assert_eq!(app.call("GET", "/api/app", Value::Null).1["link"], LINK);
    // A bad link still opens the app, without the link.
    app.call("POST", "/api/app/link", json!({}));
    assert_eq!(cmd().arg("ambar://join/a b").output().unwrap().status.code(), Some(0));
    assert_eq!(app.call("GET", "/api/app", Value::Null).1["link"], Value::Null);

    // Killed, it leaves its address behind; the next one starts all the same, on the same port.
    let port = app.port;
    drop(app);
    assert!(s.0.join("home/app.json").exists());
    let mut app = App::start(&mut cmd());
    assert_eq!(app.port, port);
    assert_eq!(app.call("POST", "/api/app/quit", json!({})).1["ok"], true);
    assert_eq!(app.wait(Duration::from_secs(20)), Some(0));
    assert!(!s.0.join("home/app.json").exists());
}

fn host_request(s: &Scratch, port: u16) -> Value {
    json!({"data": s.0.join("data"), "name": "T", "user": "ana", "mode": "tailscale", "port": port, "password": "correct horse battery"})
}

/// While the app stops its server, a second start does not hand its link to an app that is about to
/// be gone: it waits and becomes the app.
#[cfg(debug_assertions)]
#[test]
fn a_start_while_the_first_one_ends_takes_over() {
    let s = Scratch::new("ending");
    let cmd = || {
        let mut c = s.cmd();
        c.env_remove("AMBAR_NO_BROWSER").env("AMBAR_NO_WEBVIEW", "1").env("AMBAR_TEST_BROWSER", s.0.join("opened.txt"));
        c
    };
    let mut first = App::start(&mut cmd());
    assert_eq!(first.call("POST", "/api/host", host_request(&s, free_port())).1["ok"], true);
    let info = s.0.join("home/app.json");
    // An open connection makes the server take its time to stop.
    let mut idle = TcpStream::connect(("127.0.0.1", first.port)).unwrap();
    idle.write_all(b"GET / HTTP/1.1\r\n").unwrap();
    assert_eq!(first.call("POST", "/api/app/quit", json!({})).1["ok"], true);
    let start = Instant::now();
    while info.exists() && start.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let overlapped = first.child.0.try_wait().unwrap().is_none();
    let second = App::start(cmd().arg(LINK));
    assert_eq!(first.wait(Duration::from_secs(1)), Some(0), "never two at once");
    assert!(overlapped, "the first one was still ending");
    assert_eq!(second.call("GET", "/api/app", Value::Null).1["link"], LINK);
    // And it hosts the team's server again.
    assert!(!second.call("GET", "/api/start", Value::Null).1["hosting"].is_null());
}

/// A stand-in for GitHub: `releases/latest` redirects, the rest are files by the end of their path.
#[cfg(debug_assertions)]
fn releases(version: &str, files: Vec<(String, Vec<u8>)>) -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let site = format!("http://{}", l.local_addr().unwrap());
    let latest = format!("{site}/releases/tag/v{version}");
    std::thread::spawn(move || {
        for mut c in l.incoming().flatten() {
            let mut line = String::new();
            let mut r = BufReader::new(c.try_clone().unwrap());
            r.read_line(&mut line).unwrap();
            while r.read_line(&mut String::new()).unwrap() > 2 {}
            let path = line.split(' ').nth(1).unwrap_or_default().to_string();
            let (head, body): (String, &[u8]) = if path == "/releases/latest" {
                (format!("302 Found\r\nLocation: {latest}"), b"")
            } else if let Some((_, b)) = files.iter().find(|(n, _)| path.ends_with(n)) {
                ("200 OK".into(), b)
            } else {
                ("404 Not Found".into(), b"")
            };
            let _ = c.write_all(format!("HTTP/1.1 {head}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", body.len()).as_bytes());
            let _ = c.write_all(body);
        }
    });
    site
}

/// The whole way of an update: look, install over the running program, start again. A damaged
/// download and a program of another version change nothing.
#[cfg(all(debug_assertions, any(windows, all(target_os = "linux", target_env = "gnu", target_arch = "x86_64"))))]
#[test]
fn an_update_replaces_the_program_and_starts_it_again() {
    use sha2::{Digest, Sha256};
    let s = Scratch::new("update");
    let (name, asset) =
        if cfg!(windows) { ("ambar.exe", "ambar-x86_64-pc-windows-msvc.zip") } else { ("ambar", "ambar-x86_64-unknown-linux-gnu.tar.gz") };
    // The "new release" is this very program with a tail, run by a copy that takes itself for an older one.
    let (bin, new) = (s.0.join("bin"), s.0.join("new"));
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&new).unwrap();
    let exe = bin.join(name);
    std::fs::copy(EXE, &exe).unwrap();
    std::fs::copy(EXE, new.join(name)).unwrap();
    std::fs::OpenOptions::new().append(true).open(new.join(name)).unwrap().write_all(b"a new version").unwrap();
    let tar = if cfg!(windows) { PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/tar.exe") } else { "tar".into() };
    let packed = Command::new(tar).args(["-a", "-cf"]).arg(s.0.join(asset)).arg("-C").arg(&new).arg(name).status().unwrap();
    assert!(packed.success());
    let archive = std::fs::read(s.0.join(asset)).unwrap();
    let sum: String = Sha256::digest(&archive).iter().map(|b| format!("{b:02x}")).collect();
    let version = env!("CARGO_PKG_VERSION");
    let site = |version: &str, sum: &str| {
        releases(version, vec![(format!("{asset}.sha256"), format!("{sum} *{asset}\n").into_bytes()), (asset.into(), archive.clone())])
    };
    let cmd = |site: &str| {
        let mut c = Command::new(&exe);
        for (k, v) in s.cmd().get_envs() {
            match v {
                Some(v) => c.env(k, v),
                None => c.env_remove(k),
            };
        }
        c.env("AMBAR_TEST_UPDATES", site).env("AMBAR_TEST_RUNNING", "0.0.1").env_remove("AMBAR_NO_UPDATE_CHECK").current_dir(&s.0);
        c
    };
    let update = |app: &App, body: Value| app.call("POST", "/api/app/update", body).1;
    let len = |p: &PathBuf| std::fs::metadata(p).unwrap().len();
    let before = len(&exe);

    for (site, why) in
        [(site(version, &"0".repeat(64)), "damaged"), (site("99.0.0", &sum), "does not start"), (releases(version, vec![]), "no download")]
    {
        let app = App::start(&mut cmd(&site));
        assert_eq!(update(&app, json!({}))["data"]["available"], true);
        let v = update(&app, json!({"do": "install"}));
        assert!(v["error"]["message"].as_str().is_some_and(|m| m.contains(why)), "{why}: {v}");
        assert_eq!(len(&exe), before);
        assert_eq!(std::fs::read_dir(&bin).unwrap().count(), 1, "nothing is left behind");
        // The last answer counts for a day.
        std::fs::remove_file(s.0.join("home/update.json")).unwrap();
    }

    let good = site(version, &sum);
    let opened = s.0.join("opened.txt");
    let urls = || std::fs::read_to_string(&opened).unwrap_or_default().lines().map(String::from).collect::<Vec<_>>();
    let mut c = cmd(&good);
    c.env_remove("AMBAR_NO_BROWSER").env("AMBAR_NO_WEBVIEW", "1").env("AMBAR_TEST_BROWSER", &opened);
    let mut app = App::start(&mut c);
    let v = update(&app, json!({"do": "set", "auto": false}));
    assert_eq!((&v["data"]["auto"], &v["data"]["can_restart"]), (&json!(false), &json!(true)), "{v}");
    assert_eq!(update(&app, json!({}))["data"]["latest"], Value::Null, "it does not look when it is switched off");
    let v = update(&app, json!({"do": "look_now"}));
    assert_eq!((&v["data"]["latest"], &v["data"]["available"], &v["data"]["auto"]), (&json!(version), &json!(true), &json!(false)), "{v}");
    let v = update(&app, json!({"do": "install"}));
    assert_eq!((&v["data"]["ready"], &v["data"]["available"]), (&json!(version), &json!(false)), "{v}");
    assert_eq!(len(&exe), len(&new.join(name)));
    assert_eq!(update(&app, json!({"do": "install"}))["ok"], false, "once is enough");

    assert_eq!(update(&app, json!({"do": "restart"}))["ok"], true);
    // Windows starts a new process; elsewhere this one goes on as the new program.
    if cfg!(windows) {
        assert_eq!(app.wait(Duration::from_secs(30)), Some(0));
    }
    let start = Instant::now();
    while urls().len() < 2 && start.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let url = urls().get(1).cloned().expect("the app opened again");
    let (address, code) = url.split_once("/#code=").unwrap();
    app.port = address.rsplit(':').next().unwrap().parse().unwrap();
    app.token = app.call("POST", "/api/session", json!({"code": code})).1["data"]["token"].as_str().unwrap().into();
    assert_eq!(app.call("POST", "/api/app/quit", json!({})).1["ok"], true);
    let start = Instant::now();
    while TcpStream::connect(("127.0.0.1", app.port)).is_ok() && start.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(50));
    }
    // Windows keeps a program that has just ended for a moment.
    std::thread::sleep(Duration::from_millis(1500));
}

/// The page may go away while its server is made: that is finished all the same.
#[test]
fn hosting_survives_a_page_that_goes_away() {
    let s = Scratch::new("gone");
    let app = App::start(s.cmd().args(["ui", "--no-browser"]));
    let body = host_request(&s, free_port()).to_string();
    let mut c = TcpStream::connect(("127.0.0.1", app.port)).unwrap();
    let head = format!(
        "POST /api/host HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-Ambar-Token: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        app.port,
        app.token,
        body.len()
    );
    c.write_all(head.as_bytes()).unwrap();
    std::thread::sleep(Duration::from_millis(30));
    drop(c);
    let start = Instant::now();
    while app.call("GET", "/api/app", Value::Null).1["hosting"] != true {
        assert!(start.elapsed() < Duration::from_secs(20), "the server never came");
        std::thread::sleep(Duration::from_millis(50));
    }
    // It is joined too, not half made.
    let v = app.call("POST", "/api/host", json!({})).1;
    assert_eq!(v["data"]["user"], "ana", "{v}");
}

/// The app opens although its server cannot start, says why, and can be told to try again.
#[test]
fn a_server_that_cannot_come_back_says_why() {
    let s = Scratch::new("resume");
    let port = free_port();
    let mut app = App::start(s.cmd().args(["ui", "--no-browser"]));
    assert_eq!(app.call("POST", "/api/host", host_request(&s, port)).1["ok"], true);
    assert_eq!(app.call("GET", "/api/hosting", Value::Null).1["data"]["error"], Value::Null);
    app.call("POST", "/api/app/quit", json!({}));
    assert_eq!(app.wait(Duration::from_secs(20)), Some(0));

    let taken = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    let app = App::start(s.cmd().args(["ui", "--no-browser"]));
    let v = app.call("GET", "/api/hosting", Value::Null).1;
    let (running, error) = (&v["data"]["running"], &v["data"]["error"]);
    assert_eq!(running, false, "{v}");
    assert!(error["code"].is_string() && !error["message"].as_str().unwrap().is_empty() && error.get("hint").is_some(), "{v}");
    let start = app.call("GET", "/api/start", Value::Null).1;
    assert_eq!((&start["hosting"], &start["hosting_error"]), (&Value::Null, error));
    // Still so after another try, until one succeeds.
    assert_eq!(app.call("POST", "/api/host", json!({})).1["ok"], false);
    assert!(app.call("GET", "/api/hosting", Value::Null).1["data"]["error"].is_object());
    drop(taken);
    let v = app.call("POST", "/api/host", json!({})).1;
    assert_eq!(v["ok"], true, "{v}");
    let v = app.call("GET", "/api/hosting", Value::Null).1;
    assert_eq!((&v["data"]["running"], &v["data"]["error"]), (&json!(true), &Value::Null), "{v}");
}

fn png(size: u32) -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
    let head = [&size.to_be_bytes()[..], &size.to_be_bytes(), &[8, 6, 0, 0, 0]].concat();
    for (kind, data) in [(b"IHDR", &head[..]), (b"IDAT", &[1, 2, 3]), (b"IEND", &[])] {
        b.extend((data.len() as u32).to_be_bytes());
        b.extend(kind);
        b.extend(data);
        b.extend([0; 4]);
    }
    b
}

#[test]
fn thumbnails_and_browse() {
    let s = Scratch::new("thumb");
    let app = App::start(s.cmd().args(["ui", "--no-browser"]));
    let v = app.call("POST", "/api/host", host_request(&s, free_port())).1;
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(app.call("GET", "/api/app", Value::Null).1["hosting"], true);

    let ws = s.0.join("ws");
    std::fs::create_dir_all(ws.join("Content")).unwrap();
    let picture = png(256);
    let asset = [&[0xC1, 0x83, 0x2A, 0x9E, 1, 2, 3][..], &picture, &[9; 50]].concat();
    std::fs::write(ws.join("Content/Hero.uasset"), &asset).unwrap();
    std::fs::write(ws.join("Content/Plain.uasset"), [7; 500]).unwrap();
    std::fs::write(ws.join("logo.png"), &picture).unwrap();
    std::fs::write(ws.join("notes.txt"), b"x").unwrap();
    std::fs::write(s.0.join("secret.png"), &picture).unwrap();
    let op = |op: &str, args: Value| app.call("POST", "/api/op", json!({"op": op, "dir": ws, "args": args})).1;
    let v = op("create", json!({"engine": "unreal"}));
    assert_eq!(v["ok"], true, "{v}");

    let dir = ws.to_string_lossy().replace('\\', "/").replace(':', "%3A").replace(' ', "%20");
    let token = format!("X-Ambar-Token: {}\r\n", app.token);
    let thumb = |p: &str| app.raw("GET", &format!("/api/thumb?dir={dir}&path={p}"), &token, "");
    for p in ["Content/Hero.uasset", "logo.png"] {
        let (st, head, body) = thumb(p);
        assert_eq!((st, body == picture), (200, true), "{p}");
        assert!(head.contains("content-type: image/png") && head.contains("nosniff"), "{head}");
    }
    for (p, want) in [("Content/Plain.uasset", 404), ("notes.txt", 404), ("Content/None.uasset", 404), ("..%2Fsecret.png", 400)] {
        assert_eq!(thumb(p).0, want, "{p}");
    }

    // Opening: headless here, so only the decision is made.
    let open = |p: String, mode: &str| app.call("POST", "/api/open", json!({"path": p, "mode": mode})).1;
    let at = |p: &str| ws.join(p).display().to_string();
    std::fs::write(ws.join("logo.png.exe"), b"MZ").unwrap();
    std::fs::write(ws.join("run.bat"), b"exit").unwrap();
    std::fs::create_dir_all(ws.join("folder.png")).unwrap();
    for (p, want) in [
        ("logo.png", "file"),
        ("Content/Hero.uasset", "file"),
        ("logo.png.exe", "folder"),
        ("run.bat", "folder"),
        ("folder.png", "folder"),
        ("Content", "folder"),
    ] {
        assert_eq!(open(at(p), "file")["data"]["opened"], want, "{p}");
        assert_eq!(open(at(p), "folder")["data"]["opened"], "folder", "{p}");
    }
    assert_eq!(app.call("POST", "/api/open", json!({"path": at("logo.png")})).1["data"]["opened"], "folder", "as before");
    assert_eq!(open(s.0.join("secret.png").display().to_string(), "file")["error"]["code"], "forbidden");
    assert_eq!(open(at("../secret.png"), "file")["error"]["code"], "forbidden");
    assert_eq!(open(at("none.png"), "file")["error"]["code"], "not_found");
    assert_eq!(open("logo.png".into(), "file")["ok"], false, "not absolute");
    #[cfg(windows)]
    {
        // Other spellings of a name open what they lead to, or nothing.
        for p in ["run.bat.", "run.bat ", "run.bat::$DATA", "logo.png.exe."] {
            assert_ne!(open(at(p), "file")["data"]["opened"], "file", "{p}");
        }
        std::fs::write(ws.join("run.bat:x.png"), b"x").unwrap();
        std::fs::write(ws.join("notes.txt:x.png"), b"x").unwrap();
        for p in ["run.bat:x.png", "notes.txt:x.png"] {
            assert_ne!(open(at(p), "file")["data"]["opened"], "file", "{p}");
        }
    }
    for p in ["logo.png.exe", "run.bat"] {
        std::fs::remove_file(ws.join(p)).unwrap();
    }
    std::fs::remove_dir(ws.join("folder.png")).unwrap();

    let v = op("browse", json!({}));
    let want = json!({"name": "Content", "files": 2, "size": asset.len() + 500, "changed": 2, "locked": 0, "incoming": 0});
    assert_eq!(v["data"]["folders"][0], want, "{v}");
    let v = op("browse", json!({"path": "Content"}));
    assert_eq!(v["data"]["path"], "Content");
    assert_eq!(v["data"]["files"][0]["path"], "Content/Hero.uasset", "{v}");
    assert_eq!(op("browse", json!({"path": "../x"}))["ok"], false);

    // Before and after: the same file as of two changes, while the working copy has a third version.
    let submit = || {
        let v = op("submit", json!({"message": "m"}));
        assert_eq!(v["ok"], true, "{v}");
        v["data"]["change"].as_u64().unwrap()
    };
    // Submitted assets are read-only until they are locked.
    let lock = || {
        let v = op("edit", json!({"paths": ["Content/Hero.uasset", "logo.png"]}));
        assert_eq!(v["ok"], true, "{v}");
    };
    let first = submit();
    lock();
    let after = png(128);
    std::fs::write(ws.join("Content/Hero.uasset"), [&[1, 2, 3][..], &after].concat()).unwrap();
    std::fs::write(ws.join("logo.png"), &after).unwrap();
    let second = submit();
    lock();
    std::fs::write(ws.join("Content/Hero.uasset"), [7; 40]).unwrap();
    for p in ["Content/Hero.uasset", "logo.png"] {
        for (rev, want) in [(first, &picture), (second, &after)] {
            let (st, _, body) = thumb(&format!("{p}&rev={rev}"));
            assert_eq!((st, &body == want), (200, true), "{p} at {rev}");
        }
        assert_eq!(thumb(&format!("{p}&rev=0")).0, 404, "{p}");
    }
    assert_eq!(thumb("Content/Hero.uasset").0, 404, "the working copy has no picture now");
    assert_eq!(thumb(&format!("Content/Plain.uasset&rev={first}")).0, 404);
    assert_eq!(thumb(&format!("..%2Fsecret.png&rev={first}")).0, 400);
}
