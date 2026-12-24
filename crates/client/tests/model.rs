//! Randomised model test: three workspaces write, delete, move, rename by case, sync (also single
//! files back to old revisions), submit, resolve and revert at random (seeded); commands are killed
//! part way and run again, files are held open by "another program", and files are rewritten in
//! place within the mtime granularity while Ambar works. Afterwards every workspace is
//! byte-identical, and every content a user wrote that Ambar replaced without it being submitted is
//! in that workspace's trash.

mod common;

use ambar_client::{Ctx, Progress, SubmitOpts, Using, Workspace};
use ambar_core::model::*;
use common::*;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// Panic payload of a simulated kill.
struct Killed;

/// Injected trouble, armed for one command at a time.
#[derive(Default)]
struct Plan {
    /// Die at the n-th progress update of a stage (any stage if None).
    kill: Option<(Option<&'static str>, u64)>,
    /// At the first progress update of a stage, rewrite a recently written file in place: same
    /// size, mtime put back (as on a disk with coarse timestamps), then let the racy window pass.
    rewrite: Option<(&'static str, u64)>,
    count: u64,
    /// Set when the kill fired (a panic in a scoped thread reaches the caller with another payload).
    killed: bool,
    rewrites: Vec<(String, Vec<u8>, Vec<u8>)>,
}

struct Chaos {
    root: PathBuf,
    plan: Mutex<Plan>,
}

impl Progress for Chaos {
    fn update(&self, stage: &str, done: u64, _total: u64) {
        let mut p = self.plan.lock().unwrap();
        if let Some((s, at)) = p.kill
            && s.is_none_or(|s| s == stage)
        {
            p.count += 1;
            if p.count >= at {
                p.kill = None;
                p.killed = true;
                drop(p);
                std::panic::panic_any(Killed);
            }
        }
        if let Some((s, id)) = p.rewrite
            && s == stage
            && (stage != "hash" || done > 0)
            && let Some(r) = rewrite_recent(&self.root, id)
        {
            if debug() {
                eprintln!("  same-tick rewrite of {} during {stage}", r.0);
            }
            p.rewrite = None;
            p.rewrites.push(r);
            drop(p);
            std::thread::sleep(Duration::from_millis(2100));
        }
    }
}

/// Only a file written less than ~1 s ago: an older one rewritten with its old mtime is beyond what
/// any size-and-mtime check can see.
fn rewrite_recent(root: &Path, id: u64) -> Option<(String, Vec<u8>, Vec<u8>)> {
    for k in 0..NAMES.len() {
        let name = NAMES[(id as usize + k) % NAMES.len()];
        let path = ambar_core::paths::to_disk(root, name);
        let Ok(m) = std::fs::metadata(&path) else { continue };
        let mtime = m.modified().ok()?;
        let young = SystemTime::now().duration_since(mtime).map(|d| d < Duration::from_millis(1000)).unwrap_or(true);
        if !m.is_file() || m.permissions().readonly() || m.len() == 0 || !young {
            continue;
        }
        let old = std::fs::read(&path).ok()?;
        let mut new = old.clone();
        let n = new.len();
        let i = (0..n).map(|j| (id as usize + j * 7) % n).find(|&i| new[i].is_ascii_lowercase()).unwrap_or(id as usize % n);
        new[i] = if new[i].is_ascii_lowercase() { b'a' + (new[i] - b'a' + 1 + (id % 25) as u8) % 26 } else { new[i] ^ 1 };
        let f = std::fs::File::options().write(true).truncate(true).open(&path).ok()?;
        use std::io::Write;
        (&f).write_all(&new).ok()?;
        f.set_modified(mtime).ok()?;
        return Some((name.to_string(), old, new));
    }
    None
}

fn debug() -> bool {
    std::env::var("AMBAR_MODEL_DEBUG").is_ok()
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

const NAMES: [&str; 9] = ["a.txt", "b.txt", "c.txt", "d/e.txt", "d/f.txt", "g.png", "h.png", "d/i.png", "x/y/z.txt"];

fn files_of(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let path = e.path();
            if e.file_name() == ".ambar" {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else {
                let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                out.insert(rel, std::fs::read(&path).unwrap());
            }
        }
    }
    out
}

/// A text edit of one line of the current content, so that edits of different lines merge.
fn text(rng: &mut Rng, current: Option<&[u8]>, id: u64) -> Vec<u8> {
    let mut lines: Vec<String> = match current.and_then(|c| std::str::from_utf8(c).ok()).filter(|c| !c.contains("<<<<<<<")) {
        Some(c) if c.lines().count() == 10 => c.lines().map(String::from).collect(),
        _ => (0..10).map(|i| format!("line {i}: base")).collect(),
    };
    let i = rng.below(10);
    lines[i] = format!("line {i}: edit {id}");
    let eol = if id.is_multiple_of(3) { "\r\n" } else { "\n" };
    lines.join(eol).into_bytes()
}

fn check_safe(users: &[User], submitted: &HashSet<Vec<u8>>, when: &str) {
    for (i, u) in users.iter().enumerate() {
        let mut safe: HashSet<Vec<u8>> = restorable_trash(&u.ws).into_iter().collect();
        safe.extend(files_of(u.root()).into_values());
        if let Ok(rd) = std::fs::read_dir(u.root().join(".ambar/conflicts")) {
            safe.extend(rd.flatten().filter_map(|e| std::fs::read(e.path()).ok()));
        }
        for c in &u.written {
            assert!(submitted.contains(c) || safe.contains(c), "{when}: user {i} lost {:?}", String::from_utf8_lossy(c));
        }
    }
}

struct User {
    ws: Workspace,
    home: usize,
    chaos: Arc<Chaos>,
    /// Contents this user wrote and did not overwrite or delete themselves.
    written: HashSet<Vec<u8>>,
}

impl User {
    fn new(ws: Workspace, homes: &[ambar_client::Home], home: usize) -> User {
        let root = ws.root().to_path_buf();
        drop(ws);
        let chaos = Arc::new(Chaos { root: root.clone(), plan: Mutex::default() });
        let ws = Workspace::open_in(&homes[home], &root, Ctx { agent: None, progress: chaos.clone() }).unwrap();
        User { ws, home, chaos, written: HashSet::new() }
    }
    fn root(&self) -> &Path {
        self.ws.root()
    }
    /// Runs a command with trouble armed; a killed command leaves the workspace to be reopened, as
    /// after a crash. Returns None if it was killed.
    fn run<T>(&mut self, homes: &[ambar_client::Home], plan: Plan, f: impl FnOnce(&Workspace) -> T) -> Option<T> {
        *self.chaos.plan.lock().unwrap() = plan;
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&self.ws)));
        let done = std::mem::take(&mut *self.chaos.plan.lock().unwrap_or_else(|e| e.into_inner()));
        for (_, old, new) in done.rewrites {
            self.written.remove(&old);
            self.written.insert(new);
        }
        match r {
            Ok(v) => Some(v),
            Err(_) if done.killed => {
                if debug() {
                    eprintln!("  killed");
                }
                let root = self.root().to_path_buf();
                self.chaos = Arc::new(Chaos { root: root.clone(), plan: Mutex::default() });
                self.ws = Workspace::open_in(&homes[self.home], &root, Ctx { agent: None, progress: self.chaos.clone() }).unwrap();
                None
            }
            Err(e) => std::panic::resume_unwind(e),
        }
    }
    /// The user replaces or deletes a file: its content is gone by their own choice.
    fn forget(&mut self, rel: &str) {
        if let Ok(c) = std::fs::read(ambar_core::paths::to_disk(self.root(), rel)) {
            self.written.remove(&c);
        }
    }
    fn write(&mut self, rel: &str, bytes: Vec<u8>) {
        if std::env::var("AMBAR_MODEL_DEBUG").is_ok() {
            eprintln!("  write {rel} {:?}", String::from_utf8_lossy(&bytes[..bytes.len().min(400)]).replace('\n', "|"));
        }
        self.forget(rel);
        write(self.root(), rel, &bytes);
        self.written.insert(bytes);
    }
}

/// What the server got: every file of the change, exported (the oracle is the server, not this
/// workspace's own idea of what it sent).
fn record_change(u: &User, change: u64, submitted: &mut HashSet<Vec<u8>>) {
    let out = u.root().parent().unwrap().join(format!("export-{}", u.home));
    for f in u.ws.show(change).unwrap().changed.iter().filter(|f| f.op != FileOp::Delete) {
        u.ws.export(&f.path, change, &out).unwrap();
        submitted.insert(std::fs::read(&out).unwrap());
    }
}

fn submit_result(u: &User, r: ambar_core::Result<SubmitReport>, submitted: &mut HashSet<Vec<u8>>, in_use_ok: bool) -> bool {
    match r {
        Ok(r) => {
            record_change(u, r.change, submitted);
            true
        }
        Err(e) if matches!(e.code, Code::Outdated | Code::Conflicts | Code::NothingToSubmit | Code::Locked) => {
            if debug() {
                eprintln!("submit refused: {e:?}");
            }
            false
        }
        Err(e) if in_use_ok && matches!(e.code, Code::FileInUse | Code::FileChanged) => false,
        Err(e) => panic!("submit failed: {e:?}"),
    }
}

fn opts() -> SubmitOpts {
    SubmitOpts { confirm_mass_delete: true, ..Default::default() }
}

fn try_submit(u: &User, submitted: &mut HashSet<Vec<u8>>) -> bool {
    submit_result(u, u.ws.submit("random", &[], opts()), submitted, false)
}

/// Submit with trouble armed; a killed submit is run again at once, as a user would (it then
/// finishes the change the server may already have).
fn chaos_submit(u: &mut User, homes: &[ambar_client::Home], plan: Plan, submitted: &mut HashSet<Vec<u8>>) {
    match u.run(homes, plan, |ws| ws.submit("random", &[], opts())) {
        Some(r) => {
            submit_result(u, r, submitted, false);
        }
        None => {
            try_submit(u, submitted);
        }
    }
}

fn sync_ok(r: &SyncReport, in_use_ok: bool) {
    assert!(
        r.skipped.iter().all(|s| s.code == Code::Conflicts || (in_use_ok && matches!(s.code, Code::FileInUse | Code::FileChanged))),
        "{r:?}"
    );
}

/// After a full sync with nothing skipped: every file not changed here is at its latest revision.
fn at_head(u: &User) {
    let names: Vec<String> = NAMES.iter().map(|n| n.to_string()).collect();
    for f in u.ws.file_info(&names).unwrap() {
        if f.state == FileState::Unchanged && !f.head_deleted {
            assert_eq!(f.have_rev, f.head_rev, "{} was left behind by sync: {f:?}", f.path);
        }
    }
}

/// `name` with its file name's case flipped, from the spelling on disk.
#[cfg(not(target_os = "linux"))]
fn case_flipped(root: &Path, name: &str) -> Option<(String, String)> {
    let (dir, file) = name.rsplit_once('/').map(|(d, f)| (format!("{d}/"), f)).unwrap_or((String::new(), name));
    let parent = ambar_core::paths::to_disk(root, dir.trim_end_matches('/'));
    let real = std::fs::read_dir(&parent)
        .ok()?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|n| n.eq_ignore_ascii_case(file))?;
    let flipped: String =
        real.chars().map(|c| if c.is_ascii_lowercase() { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() }).collect();
    Some((format!("{dir}{real}"), format!("{dir}{flipped}")))
}

fn resolve_all(u: &mut User, using: Option<Using>, rng: &mut Rng, id: &mut u64) {
    let st = u.ws.status(&[], false).unwrap();
    for f in st.changes.iter().filter(|f| f.state == FileState::Conflict) {
        let using = using.unwrap_or([Using::Mine, Using::Theirs, Using::Merged][rng.below(3)]);
        if using == Using::Merged {
            *id += 1;
            let cur = std::fs::read(ambar_core::paths::to_disk(u.root(), &f.path)).ok();
            let bytes = if f.path.ends_with(".png") { noise(300, *id) } else { text(rng, cur.as_deref(), *id) };
            u.write(&f.path, bytes);
        }
        let r = u.ws.resolve(std::slice::from_ref(&f.path), using).unwrap();
        assert!(r.skipped.is_empty(), "{r:?}");
    }
}

#[test]
fn random_workspaces_converge_and_lose_nothing() {
    let seed: u64 = std::env::var("AMBAR_MODEL_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0x5eed_1234_abcd);
    eprintln!("model seed {seed}");
    let mut rng = Rng(seed.wrapping_mul(2).wrapping_add(1));
    let srv = TestServer::start();
    let homes: Vec<_> = ["u0", "u1", "u2"].iter().map(|n| srv.user(n, Role::Member)).collect();
    let dir = srv.folder("u0");
    write(&dir, "a.txt", &text(&mut rng, None, 0));
    let first = create(&homes[0], &dir, "M", Engine::Other);
    submit(&first, "init");
    let mut users = vec![User::new(first, &homes, 0)];
    for (i, h) in homes.iter().enumerate().skip(1) {
        let (ws, _) = clone(h, "M", &srv.folder(&format!("u{i}")));
        users.push(User::new(ws, &homes, i));
    }
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let rethrown = info.payload().downcast_ref::<&str>().is_some_and(|m| m.contains("scoped thread panicked"));
        if info.payload().downcast_ref::<Killed>().is_none() && !rethrown {
            default_hook(info)
        }
    }));
    let mut injected = 0;
    let mut submitted: HashSet<Vec<u8>> = HashSet::new();
    let mut id = 1u64;
    let start = Instant::now();
    let mut steps = 0;
    while steps < 220 && start.elapsed() < Duration::from_secs(20) {
        steps += 1;
        let ui = rng.below(3);
        let u = &mut users[ui];
        let homes = &homes;
        let name = NAMES[rng.below(NAMES.len())];
        let op = rng.below(100);
        let debug = std::env::var("AMBAR_MODEL_DEBUG").is_ok();
        if debug {
            eprintln!("step {steps} user {ui} op {op} {name}");
        }
        match op {
            0..31 => {
                id += 1;
                let cur = std::fs::read(ambar_core::paths::to_disk(u.root(), name)).ok();
                let bytes = if name.ends_with(".png") { noise(200 + rng.below(300), id) } else { text(&mut rng, cur.as_deref(), id) };
                u.write(name, bytes);
            }
            31..34 => {
                // Check out (locks binaries).
                match u.ws.edit(&[name.to_string()], false) {
                    Ok(r) => {
                        if debug {
                            eprintln!("  edit {r:?}");
                        }
                    }
                    Err(e) if e.code == Code::NotFound => {}
                    Err(e) => panic!("edit {name}: {e:?}"),
                }
            }
            34..40 => {
                if exists(u.root(), name) {
                    u.forget(name);
                    std::fs::remove_file(ambar_core::paths::to_disk(u.root(), name)).unwrap();
                }
            }
            40..44 => {
                let to = NAMES[rng.below(NAMES.len())];
                if exists(u.root(), name) && !exists(u.root(), to) {
                    let dest = ambar_core::paths::to_disk(u.root(), to);
                    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
                    std::fs::rename(ambar_core::paths::to_disk(u.root(), name), dest).unwrap();
                }
            }
            44..48 => {
                // Mostly a file that has been left alone for a while (its state row then trusted by
                // size and mtime, which a rename keeps).
                #[cfg(not(target_os = "linux"))]
                let oldest = NAMES
                    .iter()
                    .filter_map(|n| {
                        std::fs::metadata(ambar_core::paths::to_disk(u.root(), n)).and_then(|m| m.modified()).ok().map(|t| (t, *n))
                    })
                    .min()
                    .map_or(name, |(_, n)| n);
                #[cfg(not(target_os = "linux"))]
                if let Some((from, to)) = case_flipped(u.root(), oldest) {
                    let old = std::fs::metadata(ambar_core::paths::to_disk(u.root(), &from))
                        .and_then(|m| m.modified())
                        .is_ok_and(|t| t.elapsed().is_ok_and(|e| e > Duration::from_millis(2200)));
                    if old {
                        u.ws.status(&[], false).unwrap();
                    }
                    if debug {
                        eprintln!("  case rename of an old file: {old}");
                    }
                    if debug {
                        eprintln!("  case rename {from} -> {to}");
                    }
                    std::fs::rename(ambar_core::paths::to_disk(u.root(), &from), ambar_core::paths::to_disk(u.root(), &to)).unwrap();
                }
            }
            48..62 => {
                let r = u.ws.sync(&[], None).unwrap();
                if debug {
                    eprintln!("  sync {r:?}");
                }
                sync_ok(&r, false);
                if r.skipped.is_empty() && r.conflicts.is_empty() {
                    at_head(u);
                }
            }
            62..66 => {
                // One file back to an old revision (or forward to one).
                let head = u.ws.history(None, Some(1), None).unwrap()[0].change;
                let rev = 1 + rng.below(head as usize) as u64;
                match u.ws.sync(&[name.to_string()], Some(rev)) {
                    Ok(r) => {
                        if debug {
                            eprintln!("  sync {name} --to {rev} {r:?}");
                        }
                        sync_ok(&r, false);
                    }
                    Err(e) if e.code == Code::NotFound => {}
                    Err(e) => panic!("sync {name} --to {rev}: {e:?}"),
                }
            }
            66..78 => {
                try_submit(u, &mut submitted);
            }
            78..84 => resolve_all(u, None, &mut rng, &mut id),
            84..89 => {
                let st = u.ws.status(&[], false).unwrap();
                if let Some(f) = st.changes.get(rng.below(st.changes.len().max(1))) {
                    if debug {
                        eprintln!("  revert {}", f.path);
                    }
                    u.ws.revert(std::slice::from_ref(&f.path)).unwrap();
                }
            }
            89..94 => {
                // Killed part way, then whatever the user runs next.
                let stage = [None, None, None, Some("hash"), Some("upload"), Some("submit"), Some("download"), Some("write")][rng.below(8)];
                let at = 1 + rng.below(3) as u64;
                let plan = Plan { kill: Some((stage, at)), ..Default::default() };
                if debug {
                    eprintln!("  kill at {stage:?} {at}");
                }
                match rng.below(3) {
                    0 => {
                        if let Some(r) = u.run(homes, plan, |ws| ws.sync(&[], None)) {
                            sync_ok(&r.unwrap(), false);
                        }
                    }
                    1 => chaos_submit(u, homes, plan, &mut submitted),
                    _ => {
                        let st = u.ws.status(&[], false).unwrap();
                        if let Some(f) = st.changes.get(rng.below(st.changes.len().max(1))).map(|f| f.path.clone())
                            && let Some(r) = u.run(homes, plan, |ws| ws.revert(std::slice::from_ref(&f)))
                        {
                            r.unwrap();
                        }
                    }
                }
            }
            94..97 if injected < 3 => {
                let stage = ["hash", "upload", "submit", "write"][rng.below(4)];
                id += 1;
                let plan = Plan { rewrite: Some((stage, id)), ..Default::default() };
                if debug {
                    eprintln!("  before rewrite op: {:?}", changes(&u.ws));
                }
                match stage {
                    "write" => {
                        if let Some(r) = u.run(homes, plan, |ws| ws.sync(&[], None)) {
                            sync_ok(&r.unwrap(), false);
                        }
                    }
                    "hash" => {
                        u.run(homes, plan, |ws| ws.status(&[], false).unwrap());
                    }
                    _ => chaos_submit(u, homes, plan, &mut submitted),
                }
                injected += 1;
                if debug {
                    eprintln!("  after rewrite op: {:?}", changes(&u.ws));
                }
            }
            _ => {
                // Held open by another program while a command runs.
                #[cfg(windows)]
                {
                    use std::os::windows::fs::OpenOptionsExt;
                    let share = if rng.below(2) == 0 { 0 } else { 1 };
                    let which = rng.below(3);
                    if which == 2 && name.ends_with(".png") {
                        // Checked out and changed: a revert that cannot happen must keep the lock.
                        let _ = u.ws.edit(&[name.to_string()], false);
                        id += 1;
                        if exists(u.root(), name) {
                            u.write(name, noise(200 + rng.below(300), id));
                        }
                    }
                    if let Ok(h) = std::fs::OpenOptions::new().read(true).share_mode(share).open(ambar_core::paths::to_disk(u.root(), name))
                    {
                        if debug {
                            eprintln!("  {name} held open (share {share}), command {which}");
                        }
                        match which {
                            0 => sync_ok(&u.ws.sync(&[], None).unwrap(), true),
                            1 => {
                                let r = u.ws.submit("random", &[], opts());
                                submit_result(u, r, &mut submitted, true);
                            }
                            _ => {
                                let mine = |u: &User| {
                                    u.ws.file_info(&[name.to_string()])
                                        .ok()
                                        .and_then(|f| f.into_iter().next())
                                        .and_then(|f| f.lock)
                                        .is_some_and(|l| l.mine)
                                };
                                let held = mine(u);
                                if let Ok(r) = u.ws.revert(&[name.to_string()]) {
                                    if debug {
                                        eprintln!("  revert while open {r:?}");
                                    }
                                    if held && !r.skipped.is_empty() {
                                        assert!(mine(u), "revert of {name} did not happen but its lock was released: {r:?}");
                                    }
                                }
                            }
                        }
                        drop(h);
                    }
                }
            }
        }
        if debug {
            check_safe(&users, &submitted, &format!("step {steps}"));
        }
    }
    eprintln!("{steps} random steps in {:?}", start.elapsed());

    // Everyone lets go of their locks (keeping their changes), as a team does before a merge day.
    for u in &users {
        let id = u.ws.info().workspace;
        let mine: Vec<String> = u.ws.locks().unwrap().into_iter().filter(|l| l.workspace == id).map(|l| l.path).collect();
        if !mine.is_empty() {
            let r = u.ws.unlock(&mine, true).unwrap();
            assert!(r.denied.is_empty(), "{r:?}");
        }
    }
    // Converge: each in turn takes the others' work, keeps its own, submits.
    for ui in 0..users.len() {
        let u = &mut users[ui];
        // A conflict frozen at an older head comes back after resolving: sync until clean.
        for round in 0.. {
            assert!(round < 5, "no convergence: {:?}", changes(&u.ws));
            let r = u.ws.sync(&[], None).unwrap();
            assert!(r.skipped.iter().all(|s| s.code == Code::Conflicts), "{r:?}");
            if std::env::var("AMBAR_MODEL_DEBUG").is_ok() {
                eprintln!("  converge sync {r:?}");
                eprintln!(
                    "  conflicts {:?}",
                    u.ws.status(&[], false)
                        .unwrap()
                        .changes
                        .iter()
                        .filter(|f| f.state == FileState::Conflict)
                        .map(|f| &f.path)
                        .collect::<Vec<_>>()
                );
            }
            resolve_all(u, Some(Using::Mine), &mut rng, &mut id);
            if std::env::var("AMBAR_MODEL_DEBUG").is_ok() {
                eprintln!("  after resolve {:?}", changes(&u.ws));
            }
            if r.skipped.is_empty() && r.conflicts.is_empty() {
                break;
            }
        }
        try_submit(u, &mut submitted);
        assert!(changes(&u.ws).is_empty(), "{:?}", changes(&u.ws));
        if std::env::var("AMBAR_MODEL_DEBUG").is_ok() {
            check_safe(&users, &submitted, &format!("converge {ui}"));
        }
    }
    for u in users.iter() {
        sync(&u.ws);
        assert!(changes(&u.ws).is_empty());
    }
    let reference = files_of(users[0].root());
    for (i, u) in users.iter().enumerate().skip(1) {
        let other = files_of(u.root());
        let differ: Vec<&String> = reference.keys().chain(other.keys()).filter(|k| reference.get(*k) != other.get(*k)).collect();
        assert!(differ.is_empty(), "workspaces 0 and {i} differ in {differ:?}");
    }
    for (i, u) in users.iter().enumerate() {
        let trash: HashSet<Vec<u8>> = restorable_trash(&u.ws).into_iter().collect();
        let disk: HashSet<Vec<u8>> = files_of(u.root()).into_values().collect();
        for c in &u.written {
            assert!(
                submitted.contains(c) || trash.contains(c) || disk.contains(c),
                "user {i} lost {:?}",
                String::from_utf8_lossy(&c[..c.len().min(80)])
            );
        }
    }
}
