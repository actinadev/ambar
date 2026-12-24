//! Scale check, not part of the normal suite: `cargo test -p ambar-server --release --test bulk -- --ignored --nocapture`.
mod common;

use ambar_core::chunk;
use common::*;
use std::time::Instant;

#[test]
#[ignore]
fn first_import_of_50000_files() {
    let h = Harness::new();
    let (boss, p) = h.admin_project();
    let n: usize = std::env::var("BULK_N").ok().and_then(|v| v.parse().ok()).unwrap_or(50_000);
    let mut files = Vec::with_capacity(n);
    let started = Instant::now();
    for batch in (0..n).collect::<Vec<_>>().chunks(5_000) {
        let mut body = Vec::new();
        for i in batch {
            let raw = format!("file number {i}").into_bytes();
            let m = chunk::split(&raw[..], |r, raw| {
                chunk::write_frame(&mut body, &chunk::parse_id(&r.id)?, &chunk::compress(&raw)?);
                Ok(())
            })
            .unwrap();
            files.push(add(&format!("Content/Dir{}/Asset{i}.uasset", i % 100), &m));
        }
        let t = Instant::now();
        boss.post_raw(&format!("/v1/projects/{p}/chunks"), body).unwrap();
        println!("batch of {}: {:?}", batch.len(), t.elapsed());
    }
    let uploaded = started.elapsed();
    let started = Instant::now();
    assert_eq!(boss.submit(p, "ws", files).unwrap(), 1);
    let submitted = started.elapsed();
    let started = Instant::now();
    let t = boss.tree(p, "").unwrap();
    assert_eq!(t.files.len(), n);
    let delta = boss.tree(p, "?since=1").unwrap();
    assert!(delta.files.is_empty());
    println!("upload {n} chunks: {uploaded:?}, submit: {submitted:?}, full tree + empty delta: {:?}", started.elapsed());
}

/// Typical small assets: 4,000 files of 0.2–60 KB, incompressible.
#[test]
#[ignore]
fn small_files_upload() {
    let h = Harness::new();
    let (boss, p) = h.admin_project();
    let n: usize = std::env::var("BULK_N").ok().and_then(|v| v.parse().ok()).unwrap_or(4_000);
    let mut files = Vec::with_capacity(n);
    let mut batches = vec![Vec::new()];
    let mut total = 0usize;
    for i in 0..n {
        let len = 200 + (i * 7919 % 60_000);
        let raw = noise(len, i as u64 + 1);
        let body = batches.last_mut().unwrap();
        let m = chunk::split(&raw[..], |r, raw| {
            chunk::write_frame(body, &chunk::parse_id(&r.id)?, &chunk::compress(&raw)?);
            Ok(())
        })
        .unwrap();
        total += len;
        files.push(add(&format!("Content/Small{}/A{i}.uasset", i % 50), &m));
        if batches.last().unwrap().len() > 60 << 20 {
            batches.push(Vec::new());
        }
    }
    let started = Instant::now();
    for b in batches.iter().filter(|b| !b.is_empty()) {
        boss.post_raw(&format!("/v1/projects/{p}/chunks"), b.clone()).unwrap();
    }
    let uploaded = started.elapsed();
    let started = Instant::now();
    boss.submit(p, "ws", files).unwrap();
    println!(
        "{n} small chunks ({} MB) in {} batches: upload {uploaded:?}, submit {:?}",
        total >> 20,
        batches.iter().filter(|b| !b.is_empty()).count(),
        started.elapsed()
    );
    let started = Instant::now();
    let r = ambar_server::maintenance::verify(&h.data()).unwrap();
    assert!(r.problems.is_empty());
    println!("verify: {:?}", started.elapsed());
}

/// One big file: upload in 64 MiB batches, then verify throughput.
#[test]
#[ignore]
fn big_file_verify() {
    let h = Harness::new();
    let (boss, p) = h.admin_project();
    let mb: usize = std::env::var("BULK_MB").ok().and_then(|v| v.parse().ok()).unwrap_or(512);
    let data = noise(mb << 20, 77);
    let mut batches = vec![Vec::new()];
    let m = chunk::split(&data[..], |r, raw| {
        if batches.last().unwrap().len() > 60 << 20 {
            batches.push(Vec::new());
        }
        chunk::write_frame(batches.last_mut().unwrap(), &chunk::parse_id(&r.id)?, &chunk::compress(&raw)?);
        Ok(())
    })
    .unwrap();
    let started = Instant::now();
    for b in batches {
        boss.post_raw(&format!("/v1/projects/{p}/chunks"), b).unwrap();
    }
    let up = started.elapsed();
    boss.submit(p, "ws", vec![add("big.bin", &m)]).unwrap();
    let started = Instant::now();
    let r = ambar_server::maintenance::verify(&h.data()).unwrap();
    assert!(r.problems.is_empty());
    let v = started.elapsed();
    println!("{mb} MiB: upload {up:?} ({:.0} MB/s), verify {v:?} ({:.0} MB/s)", mb as f64 / up.as_secs_f64(), mb as f64 / v.as_secs_f64());
}
