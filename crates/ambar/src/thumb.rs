//! The small picture the Unreal editor keeps inside `.uasset` and `.umap` files.
//!
//! The package is not parsed: its layout changes between engine versions. The thumbnail is a whole
//! PNG or JPEG file inside it, preceded by its width, height and length, so it is searched for.
//! The result goes to an image decoder, so only a complete image of a sane size is returned.

use ambar_core::Result;
use memchr::memmem;
use std::io::Read;
use std::path::Path;

/// Thumbnails are stored before the asset's own data, so the start of a huge file is enough.
const MAX_READ: u64 = 64 << 20;
/// Most thumbnails are found this early.
const FIRST_READ: u64 = 4 << 20;
const MAX_SIDE: u32 = 1024;
const MAX_IMAGE: usize = 8 << 20;
/// Work spent per format on one file, so that a crafted one cannot keep us busy: bytes of image data
/// searched, plus `STEP` for every place looked at. (Three bytes of a JPEG turn up by accident all the
/// time in textures, so the number of places alone says nothing.)
const MAX_WORK: usize = 128 << 20;
const STEP: usize = 16;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
const JPEG: &[u8] = b"\xff\xd8\xff";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found {
    start: usize,
    len: usize,
    width: u32,
    height: u32,
    png: bool,
    /// The numbers before the image describe it: this is the editor's thumbnail, not a texture.
    labelled: bool,
}

/// The thumbnail in a package file and its content type.
pub fn read(file: &Path) -> Result<Option<(&'static str, Vec<u8>)>> {
    let mut f = std::fs::File::open(file)?;
    let mut buf = Vec::new();
    f.by_ref().take(FIRST_READ).read_to_end(&mut buf)?;
    let mut found = find(&buf).filter(|f| f.labelled);
    if found.is_none() {
        if buf.len() as u64 == FIRST_READ {
            f.take(MAX_READ - FIRST_READ).read_to_end(&mut buf)?;
        }
        found = find(&buf);
    }
    Ok(found.map(|f| cut(&buf, f)))
}

/// The same for a package in memory: an older version, from the server.
pub fn in_bytes(b: &[u8]) -> Option<(&'static str, Vec<u8>)> {
    find(b).map(|f| cut(b, f))
}

fn cut(b: &[u8], f: Found) -> (&'static str, Vec<u8>) {
    (if f.png { "image/png" } else { "image/jpeg" }, b[f.start..f.start + f.len].to_vec())
}

/// Length, width and height of the image a slice starts with, if all of it is there.
type Measure = fn(&[u8], &mut usize) -> Option<(usize, u32, u32)>;

/// Takes one step and `bytes` off the work left; None when it is used up.
fn spend(work: &mut usize, bytes: usize) -> Option<()> {
    let left = work.checked_sub(STEP + bytes);
    *work = left.unwrap_or(0);
    left.map(|_| ())
}

/// The best image in `b`: a labelled one, else the one closest to the editor's 256 pixels.
fn find(b: &[u8]) -> Option<Found> {
    let score = |f: &Found| (!f.labelled, f.width.max(f.height).abs_diff(256), f.start);
    let mut best: Option<Found> = None;
    for (magic, measure) in [(PNG, png as Measure), (JPEG, jpeg)] {
        let mut work = MAX_WORK;
        for start in memmem::find_iter(b, magic) {
            if spend(&mut work, 0).is_none() {
                break;
            }
            let end = b.len().min(start + MAX_IMAGE);
            let Some((len, width, height)) = measure(&b[start..end], &mut work) else { continue };
            if !(1..=MAX_SIDE).contains(&width) || !(1..=MAX_SIDE).contains(&height) {
                continue;
            }
            let f = Found { start, len, width, height, png: magic == PNG, labelled: labelled(&b[..start], len, width, height) };
            if best.as_ref().is_none_or(|old| score(&f) < score(old)) {
                best = Some(f);
            }
        }
    }
    best
}

/// Width, height (negative for JPEG) and byte count, as `FObjectThumbnail` writes them.
fn labelled(before: &[u8], len: usize, width: u32, height: u32) -> bool {
    let Some(label) = before.last_chunk::<12>() else { return false };
    let int = |i: usize| i32::from_le_bytes([label[i], label[i + 1], label[i + 2], label[i + 3]]);
    int(0).unsigned_abs() == width && int(4).unsigned_abs() == height && int(8).try_into() == Ok(len)
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Length, width and height of the PNG file `b` starts with, if all of it is there.
fn png(b: &[u8], work: &mut usize) -> Option<(usize, u32, u32)> {
    if be32(b, 8)? != 13 || b.get(12..16)? != b"IHDR" {
        return None;
    }
    let (width, height) = (be32(b, 16)?, be32(b, 20)?);
    let mut at = PNG.len();
    let mut data = false;
    loop {
        spend(work, 0)?;
        let len = be32(b, at)? as usize;
        let kind = b.get(at + 4..at + 8)?;
        if !kind.iter().all(u8::is_ascii_alphabetic) {
            return None;
        }
        // Length, type, data, checksum.
        at = at.checked_add(12)?.checked_add(len)?;
        if at > b.len() {
            return None;
        }
        data |= kind == b"IDAT";
        if kind == b"IEND" {
            return (len == 0 && data).then_some((at, width, height));
        }
    }
}

/// Length, width and height of the JPEG file `b` starts with, if all of it is there.
fn jpeg(b: &[u8], work: &mut usize) -> Option<(usize, u32, u32)> {
    let mut at = 2;
    let mut size = None;
    let mut scanned = false;
    loop {
        spend(work, 0)?;
        if *b.get(at)? != 0xFF {
            return None;
        }
        let marker = *b.get(at + 1)?;
        match marker {
            0xFF => {
                at += 1; // fill byte
                continue;
            }
            0xD9 => return size.filter(|_| scanned).map(|(w, h)| (at + 2, w, h)),
            0x00 | 0x01 | 0xD0..=0xD8 => return None,
            _ => {}
        }
        let len = u16::from_be_bytes([*b.get(at + 2)?, *b.get(at + 3)?]) as usize;
        if len < 2 {
            return None;
        }
        // Frame headers: precision, height, width, number of components.
        if matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            if len < 8 {
                return None;
            }
            let s = b.get(at + 5..at + 9)?;
            size = Some((u32::from(u16::from_be_bytes([s[2], s[3]])), u32::from(u16::from_be_bytes([s[0], s[1]]))));
        }
        at += 2 + len;
        if marker == 0xDA {
            scanned = true;
            // Scan data: up to the next marker that is not a stuffed zero or a restart.
            loop {
                let skip = memchr::memchr(0xFF, b.get(at..)?);
                spend(work, skip.unwrap_or(b.len() - at))?;
                at += skip?;
                match *b.get(at + 1)? {
                    0x00 | 0xD0..=0xD7 => at += 2,
                    0xFF => at += 1,
                    0xD9 => return size.map(|(w, h)| (at + 2, w, h)),
                    _ => break, // another table, scan (progressive) or comment
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_file(w: u32, h: u32) -> Vec<u8> {
        let mut b = PNG.to_vec();
        let mut chunk = |kind: &[u8], data: &[u8]| {
            b.extend_from_slice(&(data.len() as u32).to_be_bytes());
            b.extend_from_slice(kind);
            b.extend_from_slice(data);
            b.extend_from_slice(&[0; 4]);
        };
        let mut head = [w.to_be_bytes(), h.to_be_bytes()].concat();
        head.extend_from_slice(&[8, 6, 0, 0, 0]);
        chunk(b"IHDR", &head);
        chunk(b"IDAT", &[1, 2, 3]);
        chunk(b"IEND", &[]);
        b
    }

    fn jpeg_file(w: u16, h: u16) -> Vec<u8> {
        let mut b = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 1, 2, 0xFF, 0xC0, 0, 11, 8];
        b.extend_from_slice(&h.to_be_bytes());
        b.extend_from_slice(&w.to_be_bytes());
        b.extend_from_slice(&[1, 0, 0, 0]);
        b.extend_from_slice(&[0xFF, 0xDA, 0, 2, 9, 0xFF, 0x00, 9, 0xFF, 0xD0, 9, 0xFF, 0xD9]);
        b
    }

    fn package(parts: &[&[u8]]) -> Vec<u8> {
        let mut b = vec![0xC1, 0x83, 0x2A, 0x9E];
        for p in parts {
            b.extend_from_slice(&[7; 33]);
            b.extend_from_slice(p);
        }
        b.extend_from_slice(&[7; 33]);
        b
    }

    #[test]
    fn finds_whole_images_only() {
        for img in [png_file(256, 128), jpeg_file(256, 128)] {
            let b = package(&[&img]);
            let f = find(&b).unwrap();
            assert_eq!((&b[f.start..f.start + f.len], f.width, f.height), (&img[..], 256, 128));
            // Cut anywhere, it is no image.
            for cut in 1..img.len() {
                let b = [&[1, 2, 3], &img[..cut]].concat();
                assert_eq!(find(&b), None, "cut at {cut}");
            }
        }
        assert_eq!(find(&package(&[&png_file(4096, 256), &jpeg_file(0, 9)])), None);
        assert_eq!(find(b""), None);
    }

    #[test]
    fn prefers_the_editors_thumbnail() {
        let (small, right) = (png_file(16, 16), jpeg_file(256, 256));
        let b = package(&[&small, &right]);
        assert_eq!(find(&b).unwrap().width, 256);
        // The numbers in front decide, whatever the size.
        let mut label = [16i32.to_le_bytes(), 16i32.to_le_bytes(), (small.len() as i32).to_le_bytes()].concat();
        label.extend_from_slice(&small);
        let b = package(&[&right, &label]);
        let f = find(&b).unwrap();
        assert!(f.labelled && f.width == 16);
    }

    #[test]
    fn accidental_markers_do_not_hide_the_thumbnail() {
        let img = jpeg_file(256, 256);
        // Each like the start of a JPEG, some with a believable fourth byte.
        let noise: Vec<u8> = (0..200_000u32).flat_map(|i| [0xFF, 0xD8, 0xFF, [0x12, 0xE0, 0xDB, 0xFF][i as usize % 4], 3]).collect();
        let mut label = [256i32.to_le_bytes(), (-256i32).to_le_bytes(), (img.len() as i32).to_le_bytes()].concat();
        label.extend_from_slice(&img);
        let f = find(&package(&[&noise, &label])).unwrap();
        assert!(f.labelled && !f.png && f.width == 256);
    }

    #[test]
    fn jpeg_segments() {
        let img = jpeg_file(300, 200);
        let whole = |b: &[u8]| jpeg(b, &mut { MAX_WORK });
        assert_eq!(whole(&img), Some((img.len(), 300, 200)));
        // A comment between the scan and the end.
        let mut late = img[..img.len() - 2].to_vec();
        late.extend_from_slice(&[0xFF, 0xFE, 0, 4, b'h', b'i', 0xFF, 0xD9]);
        assert_eq!(whole(&late), Some((late.len(), 300, 200)));
        // An end without any scan.
        let scan = img.windows(2).position(|w| w == [0xFF, 0xDA]).unwrap();
        assert_eq!(whole(&[&img[..scan], &[0xFF, 0xD9]].concat()), None);
        // A frame header too short to hold a size does not borrow it from what follows.
        let frame = img.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
        for len in 2..8 {
            let mut short = img.clone();
            short[frame + 3] = len;
            assert_eq!(whole(&short), None, "{len}");
        }
    }

    #[test]
    fn hostile_files_are_quick() {
        let start = std::time::Instant::now();
        let magics: Vec<u8> = JPEG.iter().copied().cycle().take(8 << 20).collect();
        assert_eq!(find(&magics), None);
        let mut endless = png_file(64, 64);
        endless.truncate(33);
        endless.extend([0, 0, 0, 0, b'a', b'b', b'C', b'd', 0, 0, 0, 0].iter().copied().cycle().take(4 << 20));
        assert_eq!(find(&endless), None);
        // Many starts that all lead through the same long chain of segments, or the same long scan.
        let starts: Vec<u8> = [0xFF, 0xD8, 0xFF, 0xE0, 0, 2].iter().copied().cycle().take(6 * 1000).collect();
        let chain: Vec<u8> = [0xFF, 0xE0, 0, 2].iter().copied().cycle().take(6 << 20).collect();
        assert_eq!(find(&[&starts[..], &chain].concat()), None);
        let head = jpeg_file(64, 64);
        let scans: Vec<u8> = head[..head.len() - 2].iter().copied().cycle().take(100_000).collect();
        let stuffed: Vec<u8> = [0xFF, 0].iter().copied().cycle().take(6 << 20).collect();
        assert_eq!(find(&[&scans[..], &stuffed].concat()), None);
        assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
    }

    /// Against the engine's own content, when Unreal is installed here:
    /// `AMBAR_TEST_ASSETS="C:\Program Files\Epic Games\UE_5.8\Engine\Content" cargo test -p ambar real_assets -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a folder of real assets"]
    fn real_assets() {
        let root = std::env::var("AMBAR_TEST_ASSETS").expect("AMBAR_TEST_ASSETS");
        let (mut files, mut found, mut labelled, mut slowest) = (0, 0, 0, std::time::Duration::ZERO);
        let mut dirs = vec![std::path::PathBuf::from(root)];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    dirs.push(p);
                } else if p.extension().is_some_and(|x| x == "uasset" || x == "umap") {
                    files += 1;
                    let start = std::time::Instant::now();
                    if let Some((_, img)) = read(&p).unwrap() {
                        found += 1;
                        labelled += usize::from(find(&std::fs::read(&p).unwrap()).unwrap().labelled);
                        if let (Some(out), true) = (std::env::var_os("AMBAR_TEST_OUT"), found % 100 == 1) {
                            let ext = if img.starts_with(PNG) { "png" } else { "jpg" };
                            std::fs::write(Path::new(&out).join(format!("{found}.{ext}")), &img).unwrap();
                        }
                    }
                    slowest = slowest.max(start.elapsed());
                }
            }
        }
        println!("{files} packages, {found} with a thumbnail ({labelled} labelled), slowest {slowest:?}");
        assert!(found > 0);
    }
}
