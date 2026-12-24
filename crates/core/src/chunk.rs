//! Content-defined chunking, content ids and the wire/disk frame. The parameters are part of the format.

use crate::model::{AmbarError, ChunkRef, Code, Manifest, Result};
use std::io::Read;

pub const MIN: usize = 256 * 1024;
pub const AVG: usize = 1024 * 1024;
pub const MAX: usize = 4 * 1024 * 1024;
const ZSTD_LEVEL: i32 = 3;
/// Largest stored form of a chunk: zstd's worst case for `MAX` bytes, rounded up.
pub const MAX_STORED: usize = MAX + 64 * 1024;
/// Longest frame body in one request or reply.
pub const MAX_BATCH: usize = 64 * 1024 * 1024;

pub type ChunkId = [u8; 32];

pub fn chunk_id(raw: &[u8]) -> ChunkId {
    *blake3::hash(raw).as_bytes()
}

pub fn parse_id(hex_id: &str) -> Result<ChunkId> {
    let mut id = [0; 32];
    // Only the canonical lowercase form: ids are used as file names and database keys.
    if hex_id.len() != 64 || hex_id.bytes().any(|b| b.is_ascii_uppercase()) || hex::decode_to_slice(hex_id, &mut id).is_err() {
        return Err(AmbarError::invalid("malformed content id"));
    }
    Ok(id)
}

/// Splits a stream, calling `each(ref, raw bytes)` in order, and returns the file's manifest.
pub fn split(reader: impl Read, mut each: impl FnMut(&ChunkRef, Vec<u8>) -> Result<()>) -> Result<Manifest> {
    let mut chunks = Vec::new();
    let mut size = 0u64;
    for c in fastcdc::v2020::StreamCDC::new(reader, MIN as _, AVG as _, MAX as _) {
        let c = c.map_err(|e| AmbarError::from(std::io::Error::from(e)))?;
        let r = ChunkRef { id: hex::encode(chunk_id(&c.data)), len: c.data.len() as u32 };
        size += c.data.len() as u64;
        each(&r, c.data)?;
        chunks.push(r);
    }
    Ok(Manifest { file_id: file_id(&chunks)?, size, chunks })
}

pub fn file_id(chunks: &[ChunkRef]) -> Result<String> {
    let mut h = blake3::Hasher::new();
    h.update(b"ambar-file-v1");
    for c in chunks {
        h.update(&parse_id(&c.id)?);
        h.update(&c.len.to_le_bytes());
    }
    Ok(h.finalize().to_hex().to_string())
}

/// Checks that a manifest received from the other side is consistent with itself.
pub fn check_manifest(m: &Manifest) -> Result<()> {
    let bad = |why| Err(AmbarError::invalid(format!("inconsistent file manifest: {why}")));
    let mut size = 0u64;
    for c in &m.chunks {
        if c.len == 0 || c.len as usize > MAX {
            return bad("chunk length");
        }
        size += c.len as u64;
    }
    if size != m.size {
        return bad("size");
    }
    if file_id(&m.chunks)? != m.file_id {
        return bad("id");
    }
    Ok(())
}

pub fn compress(raw: &[u8]) -> Result<Vec<u8>> {
    zstd::bulk::compress(raw, ZSTD_LEVEL).map_err(AmbarError::internal)
}

/// Decompresses with a hard cap and verifies the id.
pub fn open(id: &ChunkId, stored: &[u8]) -> Result<Vec<u8>> {
    let corrupt = |_| AmbarError::new(Code::Corrupt, format!("chunk {} is damaged", hex::encode(id)));
    let raw = zstd::bulk::decompress(stored, MAX).map_err(|e| corrupt(e.to_string()))?;
    if &chunk_id(&raw) != id {
        return Err(corrupt(String::new()));
    }
    Ok(raw)
}

pub fn write_frame(out: &mut Vec<u8>, id: &ChunkId, stored: &[u8]) {
    out.extend_from_slice(id);
    out.extend_from_slice(&(stored.len() as u32).to_le_bytes());
    out.extend_from_slice(stored);
}

/// Parses a whole frame body without copying. The contents are still unverified: see [`open`].
pub fn read_frames(mut body: &[u8]) -> Result<Vec<(ChunkId, &[u8])>> {
    let short = || AmbarError::invalid("truncated chunk frame");
    let mut out = Vec::new();
    while !body.is_empty() {
        let (head, rest) = body.split_at_checked(36).ok_or_else(short)?;
        let len = u32::from_le_bytes(head[32..].try_into().unwrap()) as usize;
        if len > MAX_STORED {
            return Err(AmbarError::invalid("oversized chunk"));
        }
        let (data, rest) = rest.split_at_checked(len).ok_or_else(short)?;
        out.push((head[..32].try_into().unwrap(), data));
        body = rest;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic noise (xorshift), so the golden ids below never move.
    pub fn noise(len: usize, mut x: u64) -> Vec<u8> {
        let mut v = Vec::with_capacity(len + 8);
        while v.len() < len {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            v.extend_from_slice(&x.to_le_bytes());
        }
        v.truncate(len);
        v
    }

    fn manifest(data: &[u8]) -> Manifest {
        let mut joined = Vec::new();
        let m = split(data, |_, raw| {
            joined.extend(raw);
            Ok(())
        })
        .unwrap();
        assert_eq!(joined, data);
        check_manifest(&m).unwrap();
        m
    }

    #[test]
    fn golden_ids_are_frozen() {
        // If this fails, existing repositories would stop deduplicating. Do not update the values.
        assert_eq!(manifest(b"").file_id, GOLDEN_EMPTY);
        assert_eq!(manifest(b"ambar").file_id, GOLDEN_SMALL);
        let m = manifest(&noise(10_000_000, 42));
        assert_eq!((m.chunks.len(), m.file_id.as_str()), GOLDEN_10MB);
    }
    const GOLDEN_EMPTY: &str = "4336fff279682aaba495e7b8cd6d9384af5a50a0d3e2e817f50aa41d20fb39f9";
    const GOLDEN_SMALL: &str = "b764d9b99052f47daeb5360846c24e67ea96103519f2f0a8efc8fd41bb22a39a";
    const GOLDEN_10MB: (usize, &str) = (10, "4e449d2c47d1e9d98e62ea75baf0baecb4a4375f69a04b9f6741a38b506b7203");

    #[test]
    fn insertion_keeps_most_chunks() {
        let a = noise(20_000_000, 7);
        let mut b = a.clone();
        b.splice(9_000_000..9_000_000, *b"a few inserted bytes");
        let (a, b) = (manifest(&a), manifest(&b));
        let shared = b.chunks.iter().filter(|c| a.chunks.contains(c)).count();
        assert!(shared + 3 >= b.chunks.len(), "{shared} of {} chunks shared", b.chunks.len());
    }

    #[test]
    fn frames_round_trip_and_detect_damage() {
        let (a, b) = (noise(300_000, 1), vec![0u8; MAX]);
        let mut body = Vec::new();
        for raw in [&a, &b] {
            write_frame(&mut body, &chunk_id(raw), &compress(raw).unwrap());
        }
        let frames = read_frames(&body).unwrap();
        assert_eq!(open(&frames[0].0, frames[0].1).unwrap(), a);
        assert_eq!(open(&frames[1].0, frames[1].1).unwrap(), b);
        assert!(open(&frames[0].0, frames[1].1).is_err());
        assert!(read_frames(&body[..body.len() - 1]).is_err());
        assert!(compress(&noise(MAX, 3)).unwrap().len() <= MAX_STORED);
        // A zip bomb: tiny input, more than MAX bytes out.
        let bomb = compress(&vec![0u8; MAX * 8]).unwrap();
        assert!(open(&[0; 32], &bomb).is_err());
    }

    #[test]
    fn tampered_manifests_are_refused() {
        let m = manifest(&noise(3_000_000, 9));
        let mut size = m.clone();
        size.size += 1;
        let mut order = m.clone();
        order.chunks.reverse();
        let mut id = m.clone();
        id.chunks[0].id = id.chunks[0].id.to_uppercase();
        for bad in [size, order, id] {
            assert!(check_manifest(&bad).is_err());
        }
    }
}
