//! Moving content: downloads assembled in `.ambar/tmp` with local chunk reuse, and streaming uploads.
//! Memory stays bounded: requests carry at most `BATCH` raw bytes and a few are in flight.

use crate::Progress;
use crate::fsx;
use crate::remote::Remote;
use ambar_core::chunk;
use ambar_core::model::*;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};

/// Raw bytes per chunk request; below the protocol's 64 MiB cap even for incompressible data.
const BATCH: usize = 32 * 1024 * 1024;
const WORKERS: usize = 3;
const GROUP_FILES: usize = 512;

/// Threads for blocking file work (create, write, fsync, rename). Measured on NTFS with small files:
/// 4 threads are about 4x faster than 1, and 16 are slower than 4.
pub fn io_pool() -> &'static rayon::ThreadPool {
    static POOL: std::sync::OnceLock<rayon::ThreadPool> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new().num_threads(4).thread_name(|i| format!("ambar-io-{i}")).build().expect("thread pool")
    })
}

/// A downloaded file, written, fsynced and with its final mode, waiting in `tmp`.
pub struct StagedFile {
    pub index: usize,
    pub path: PathBuf,
    pub size: u64,
    /// Modification time as read through the handle; a move keeps it.
    pub mtime_ns: i64,
    /// When the content was known (see `seal`): the row's `seen_ns`.
    pub seen_ns: i64,
}

/// One group of staged files.
pub type Staged = Vec<StagedFile>;

pub struct Job {
    pub manifest: Manifest,
    /// Make the file read-only (a lockable file not checked out here).
    pub readonly: bool,
}

/// Makes a written file durable and gives it its mode, all through the open handle.
/// Size, mtime, and a moment at which the file held exactly the content written (it is private to
/// this process until it is placed, so any moment before that).
fn seal(f: File, readonly: bool) -> std::io::Result<(u64, i64, i64)> {
    f.sync_all()?;
    if readonly {
        let mut p = f.metadata()?.permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = p.mode();
            p.set_mode(mode & !0o222);
        }
        #[cfg(not(unix))]
        p.set_readonly(true);
        f.set_permissions(p)?;
    }
    let m = f.metadata()?;
    Ok((m.len(), fsx::mtime_ns(&m), fsx::now_ns()))
}

/// Chunks that are already on this disk: id → (file, offset, length).
#[derive(Default)]
pub struct Sources {
    map: HashMap<String, (PathBuf, u64, u32)>,
}

impl Sources {
    /// Registers a local file whose content is known to be `m`.
    pub fn add(&mut self, file: PathBuf, m: &Manifest) {
        let mut off = 0u64;
        for c in &m.chunks {
            self.map.entry(c.id.clone()).or_insert_with(|| (file.clone(), off, c.len));
            off += c.len as u64;
        }
    }

    fn has(&self, id: &str) -> bool {
        self.map.contains_key(id)
    }

    /// The chunk's bytes, if the file still holds them (verified).
    fn read(&self, id: &str) -> Option<Vec<u8>> {
        let (file, off, len) = self.map.get(id)?;
        let mut f = File::open(file).ok()?;
        f.seek(SeekFrom::Start(*off)).ok()?;
        let mut buf = vec![0u8; *len as usize];
        f.read_exact(&mut buf).ok()?;
        let want = chunk::parse_id(id).ok()?;
        (chunk::chunk_id(&buf) == want).then_some(buf)
    }
}

#[derive(Default)]
pub struct Totals {
    pub downloaded: AtomicU64,
    pub reused: AtomicU64,
}

/// Downloads every job into a temporary file below `tmp` and calls `apply` with each group of
/// completed, fsynced files (from several threads). `apply` owns the files afterwards. Stops at the
/// first error; groups applied until then stay applied.
pub fn download(
    remote: &Remote,
    project: i64,
    tmp: &Path,
    jobs: &[Job],
    sources: &Sources,
    progress: &dyn Progress,
    totals: &Totals,
    apply: &(dyn Fn(Staged) + Sync),
) -> Result<()> {
    // Consecutive small files share requests; a large file is a group of its own. Sized by content,
    // not only by what must be fetched: a group is held in memory, and local copies may vanish
    // (replaced by this very sync) so that everything is fetched after all.
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut cur: Vec<usize> = Vec::new();
    let mut cur_bytes = 0usize;
    for (i, j) in jobs.iter().enumerate() {
        let need = j.manifest.size as usize;
        if !cur.is_empty() && (cur_bytes + need > BATCH || cur.len() >= GROUP_FILES) {
            groups.push(std::mem::take(&mut cur));
            cur_bytes = 0;
        }
        cur.push(i);
        cur_bytes += need;
    }
    if !cur.is_empty() {
        groups.push(cur);
    }
    let total: u64 = jobs.iter().map(|j| j.manifest.size).sum();
    let done = AtomicU64::new(0);
    let next = AtomicUsize::new(0);
    let failed: Mutex<Option<AmbarError>> = Mutex::new(None);
    let stop = AtomicBool::new(false);
    progress.update("download", 0, total);
    std::thread::scope(|s| {
        for _ in 0..WORKERS.min(groups.len()) {
            s.spawn(|| {
                loop {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    let g = next.fetch_add(1, Ordering::SeqCst);
                    let Some(group) = groups.get(g) else { return };
                    let r = group_download(
                        remote,
                        project,
                        tmp,
                        jobs,
                        group,
                        sources,
                        totals,
                        &|n| {
                            let d = done.fetch_add(n, Ordering::Relaxed) + n;
                            progress.update("download", d, total);
                        },
                        apply,
                    );
                    if let Err(e) = r {
                        stop.store(true, Ordering::SeqCst);
                        failed.lock().unwrap().get_or_insert(e);
                        return;
                    }
                }
            });
        }
    });
    match failed.into_inner().unwrap() {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

fn fetch(remote: &Remote, project: i64, ids: &[String], cache: &mut HashMap<String, Arc<Vec<u8>>>, totals: &Totals) -> Result<()> {
    let body = remote.get_chunks(project, ids)?;
    for (id, stored) in chunk::read_frames(&body)? {
        let raw = chunk::open(&id, stored)?;
        totals.downloaded.fetch_add(raw.len() as u64, Ordering::Relaxed);
        cache.insert(hex::encode(id), Arc::new(raw));
    }
    if let Some(miss) = ids.iter().find(|i| !cache.contains_key(*i)) {
        return Err(AmbarError::new(Code::Corrupt, format!("The server did not send chunk {miss}."))
            .hint("Ask the host to run `ambar verify`; then run the command again."));
    }
    Ok(())
}

fn group_download(
    remote: &Remote,
    project: i64,
    tmp: &Path,
    jobs: &[Job],
    group: &[usize],
    sources: &Sources,
    totals: &Totals,
    tick: &(dyn Fn(u64) + Sync),
    apply: &(dyn Fn(Staged) + Sync),
) -> Result<()> {
    let bytes: u64 = group.iter().map(|&j| jobs[j].manifest.size).sum();
    if bytes <= BATCH as u64 {
        return small_group(remote, project, tmp, jobs, group, sources, totals, tick, apply);
    }
    let flat: Vec<&ChunkRef> = group.iter().flat_map(|&j| jobs[j].manifest.chunks.iter()).collect();
    let mut uses: HashMap<&str, usize> = HashMap::new();
    for c in &flat {
        *uses.entry(c.id.as_str()).or_default() += 1;
    }
    let mut cache: HashMap<String, Arc<Vec<u8>>> = HashMap::new();
    let mut pos = 0usize;
    for &j in group {
        let job = &jobs[j];
        let path = tmp.join(format!("dl-{}", fsx::rand_hex(8)));
        let r = (|| -> Result<(u64, i64, i64)> {
            let mut f = BufWriter::with_capacity(1 << 20, File::create(&path)?);
            for c in &job.manifest.chunks {
                let data = if let Some(d) = cache.get(&c.id) {
                    d.clone()
                } else if let Some(d) = sources.read(&c.id) {
                    totals.reused.fetch_add(d.len() as u64, Ordering::Relaxed);
                    Arc::new(d)
                } else {
                    // This chunk and the next ones not available otherwise, up to one batch.
                    let mut ids = vec![c.id.clone()];
                    let mut seen: HashSet<&str> = HashSet::from([c.id.as_str()]);
                    let mut bytes = c.len as usize;
                    for n in &flat[pos + 1..] {
                        if bytes + n.len as usize > BATCH {
                            break;
                        }
                        if !cache.contains_key(&n.id) && !sources.has(&n.id) && seen.insert(n.id.as_str()) {
                            ids.push(n.id.clone());
                            bytes += n.len as usize;
                        }
                    }
                    fetch(remote, project, &ids, &mut cache, totals)?;
                    cache[&c.id].clone()
                };
                if data.len() != c.len as usize {
                    return Err(AmbarError::new(Code::Corrupt, format!("chunk {} has the wrong length", c.id)));
                }
                f.write_all(&data)?;
                pos += 1;
                tick(data.len() as u64);
                let u = uses.get_mut(c.id.as_str()).unwrap();
                *u -= 1;
                if *u == 0 {
                    cache.remove(&c.id);
                } else if !cache.contains_key(&c.id) {
                    cache.insert(c.id.clone(), data);
                }
            }
            let f = f.into_inner().map_err(|e| e.into_error())?;
            Ok(seal(f, job.readonly)?)
        })();
        match r {
            Ok((size, mtime_ns, seen_ns)) => apply(vec![StagedFile { index: j, path, size, mtime_ns, seen_ns }]),
            Err(e) => {
                fsx::discard(&path);
                return Err(e);
            }
        }
    }
    Ok(())
}

/// Many small files (at most one request of missing chunks): fetch, then write and fsync them all
/// in parallel, then hand them over together.
#[allow(clippy::too_many_arguments)]
fn small_group(
    remote: &Remote,
    project: i64,
    tmp: &Path,
    jobs: &[Job],
    group: &[usize],
    sources: &Sources,
    totals: &Totals,
    tick: &(dyn Fn(u64) + Sync),
    apply: &(dyn Fn(Staged) + Sync),
) -> Result<()> {
    let mut cache: HashMap<String, Arc<Vec<u8>>> = HashMap::new();
    // Requests of at most BATCH raw bytes each (the server caps a reply at 64 MiB).
    let mut batches: Vec<Vec<String>> = vec![Vec::new()];
    let mut batch_bytes = 0usize;
    let mut seen: HashSet<&str> = HashSet::new();
    for c in group.iter().flat_map(|&j| jobs[j].manifest.chunks.iter()) {
        if !seen.insert(c.id.as_str()) {
            continue;
        }
        if let Some(d) = sources.read(&c.id) {
            totals.reused.fetch_add(d.len() as u64, Ordering::Relaxed);
            cache.insert(c.id.clone(), Arc::new(d));
        } else {
            if batch_bytes + c.len as usize > BATCH && !batches.last().unwrap().is_empty() {
                batches.push(Vec::new());
                batch_bytes = 0;
            }
            batch_bytes += c.len as usize;
            batches.last_mut().unwrap().push(c.id.clone());
        }
    }
    for ids in batches.iter().filter(|b| !b.is_empty()) {
        fetch(remote, project, ids, &mut cache, totals)?;
    }
    let cache = &cache;
    let staged: Vec<Result<StagedFile>> = io_pool().install(|| {
        group
            .par_iter()
            .map(|&j| {
                let path = tmp.join(format!("dl-{}", fsx::rand_hex(8)));
                let r = (|| -> Result<(u64, i64, i64)> {
                    let mut f = BufWriter::with_capacity(256 << 10, File::create(&path)?);
                    for c in &jobs[j].manifest.chunks {
                        let data = &cache[&c.id];
                        if data.len() != c.len as usize {
                            return Err(AmbarError::new(Code::Corrupt, format!("chunk {} has the wrong length", c.id)));
                        }
                        f.write_all(data)?;
                    }
                    let f = f.into_inner().map_err(|e| e.into_error())?;
                    let sealed = seal(f, jobs[j].readonly)?;
                    tick(jobs[j].manifest.size);
                    Ok(sealed)
                })();
                match r {
                    Ok((size, mtime_ns, seen_ns)) => Ok(StagedFile { index: j, path, size, mtime_ns, seen_ns }),
                    Err(e) => {
                        fsx::discard(&path);
                        Err(e)
                    }
                }
            })
            .collect()
    });
    let mut ok = Vec::with_capacity(staged.len());
    let mut first_err = None;
    for r in staged {
        match r {
            Ok(x) => ok.push(x),
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
    }
    if let Some(e) = first_err {
        for f in ok {
            fsx::discard(&f.path);
        }
        return Err(e);
    }
    apply(ok);
    Ok(())
}

/// Downloads one file's content into memory (merges, diffs, previews).
pub fn fetch_bytes(remote: &Remote, project: i64, tmp: &Path, m: &Manifest, sources: &Sources) -> Result<Vec<u8>> {
    let file = fetch_file(remote, project, tmp, m, sources)?;
    let b = std::fs::read(&file);
    let _ = std::fs::remove_file(&file);
    Ok(b?)
}

/// Downloads one file into a temporary file below `tmp` and returns it.
pub fn fetch_file(remote: &Remote, project: i64, tmp: &Path, m: &Manifest, sources: &Sources) -> Result<PathBuf> {
    let out: Mutex<Option<PathBuf>> = Mutex::new(None);
    let jobs = [Job { manifest: m.clone(), readonly: false }];
    download(remote, project, tmp, &jobs, sources, &crate::Silent, &Totals::default(), &|staged| {
        if let Some(f) = staged.into_iter().next() {
            *out.lock().unwrap() = Some(f.path);
        }
    })?;
    out.into_inner().unwrap().ok_or_else(|| AmbarError::internal("download produced no file"))
}

pub struct Upload<'a> {
    pub path: &'a str,
    pub disk: PathBuf,
    pub manifest: &'a Manifest,
}

/// Uploads the chunks of these files that the server lacks. Reads only those chunks, verifies each
/// against the manifest (a mismatch means the file changed: `file_changed` naming it), and keeps at
/// most a few batches in memory. Returns the raw bytes sent.
pub fn upload(remote: &Remote, project: i64, files: &[Upload], progress: &dyn Progress) -> Result<u64> {
    let mut ids: Vec<String> = files.iter().flat_map(|f| f.manifest.chunks.iter().map(|c| c.id.clone())).collect();
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        return Ok(0);
    }
    let missing: HashSet<String> = remote.missing(project, &ids)?.into_iter().collect();
    if missing.is_empty() {
        return Ok(0);
    }
    let total: u64 = files
        .iter()
        .flat_map(|f| f.manifest.chunks.iter())
        .filter(|c| missing.contains(&c.id))
        .map(|c| c.len as u64)
        .collect::<Vec<_>>()
        .iter()
        .sum();
    let sent = AtomicU64::new(0);
    let failed: Mutex<Option<AmbarError>> = Mutex::new(None);
    let stop = AtomicBool::new(false);
    let (tx, rx) = mpsc::sync_channel::<(Vec<u8>, u64)>(1);
    let rx = Mutex::new(rx);
    progress.update("upload", 0, total);
    let produced = std::thread::scope(|s| -> Result<u64> {
        for _ in 0..2 {
            s.spawn(|| {
                loop {
                    let msg = rx.lock().unwrap().recv();
                    let Ok((body, raw)) = msg else { return };
                    if stop.load(Ordering::SeqCst) {
                        continue;
                    }
                    if let Err(e) = remote.put_chunks(project, body) {
                        stop.store(true, Ordering::SeqCst);
                        failed.lock().unwrap().get_or_insert(e);
                        continue;
                    }
                    let d = sent.fetch_add(raw, Ordering::Relaxed) + raw;
                    progress.update("upload", d, total);
                }
            });
        }
        let r = produce(files, &missing, &stop, &tx);
        drop(tx);
        r
    });
    if let Some(e) = failed.into_inner().unwrap() {
        return Err(e);
    }
    produced
}

fn produce(files: &[Upload], missing: &HashSet<String>, stop: &AtomicBool, tx: &mpsc::SyncSender<(Vec<u8>, u64)>) -> Result<u64> {
    let mut queued: HashSet<&str> = HashSet::new();
    let mut batch: Vec<(String, Vec<u8>)> = Vec::new();
    let mut batch_bytes = 0usize;
    let mut total = 0u64;
    let flush = |batch: &mut Vec<(String, Vec<u8>)>, bytes: &mut usize| -> Result<()> {
        if batch.is_empty() {
            return Ok(());
        }
        let stored: Vec<Result<(chunk::ChunkId, Vec<u8>)>> =
            batch.par_iter().map(|(id, raw)| Ok((chunk::parse_id(id)?, chunk::compress(raw)?))).collect();
        let mut body = Vec::with_capacity(*bytes / 2 + 1024);
        for s in stored {
            let (id, z) = s?;
            chunk::write_frame(&mut body, &id, &z);
        }
        let raw = *bytes as u64;
        batch.clear();
        *bytes = 0;
        // A closed channel means the senders stopped after an error, which the caller reports.
        let _ = tx.send((body, raw));
        Ok(())
    };
    for f in files {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let mut file: Option<File> = None;
        let mut off = 0u64;
        for c in &f.manifest.chunks {
            let start = off;
            off += c.len as u64;
            if !missing.contains(&c.id) || !queued.insert(c.id.as_str()) {
                continue;
            }
            let changed = || {
                AmbarError::new(Code::FileChanged, format!("{} changed while it was being uploaded.", f.path))
                    .hint("Save or close it in the program that is writing it, then run the command again.")
                    .paths(vec![PathProblem { path: f.path.to_string(), code: Code::FileChanged, message: "changed during upload".into() }])
            };
            if file.is_none() {
                file = Some(
                    File::open(&f.disk)
                        .map_err(|e| AmbarError::from(e).paths(vec![fsx::io_problem(f.path, &std::io::Error::other("cannot open"))]))?,
                );
            }
            let fh = file.as_mut().unwrap();
            fh.seek(SeekFrom::Start(start))?;
            let mut raw = vec![0u8; c.len as usize];
            fh.read_exact(&mut raw).map_err(|_| changed())?;
            if hex::encode(chunk::chunk_id(&raw)) != c.id {
                return Err(changed());
            }
            batch_bytes += raw.len();
            total += raw.len() as u64;
            batch.push((c.id.clone(), raw));
            if batch_bytes >= BATCH {
                flush(&mut batch, &mut batch_bytes)?;
            }
        }
    }
    flush(&mut batch, &mut batch_bytes)?;
    Ok(total)
}
