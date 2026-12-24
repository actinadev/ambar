//! Text detection, three-way merge and diffs. Line endings are preserved: a CRLF file stays CRLF.

pub const MAX_TEXT: usize = 4 * 1024 * 1024;

/// Mergeable text: at most 4 MiB, UTF-8 (with or without BOM), no NUL. UTF-16 counts as binary.
pub fn is_text(b: &[u8]) -> bool {
    if b.len() > MAX_TEXT {
        return false;
    }
    if b.starts_with(&[0xFF, 0xFE]) || b.starts_with(&[0xFE, 0xFF]) {
        return false;
    }
    let body = b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(b);
    !body.contains(&0) && std::str::from_utf8(body).is_ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Eol {
    None,
    Lf,
    Crlf,
    Mixed,
}

fn eol(b: &[u8]) -> Eol {
    let (mut lf, mut crlf) = (0usize, 0usize);
    for (i, &c) in b.iter().enumerate() {
        if c == b'\n' {
            if i > 0 && b[i - 1] == b'\r' {
                crlf += 1;
            } else {
                lf += 1;
            }
        }
    }
    match (lf, crlf) {
        (0, 0) => Eol::None,
        (_, 0) => Eol::Lf,
        (0, _) => Eol::Crlf,
        _ => Eol::Mixed,
    }
}

fn to_lf(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len());
    for (i, &c) in b.iter().enumerate() {
        if c == b'\r' && b.get(i + 1) == Some(&b'\n') {
            continue;
        }
        out.push(c);
    }
    out
}

fn to_crlf(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len() + b.len() / 32);
    for &c in b {
        if c == b'\n' {
            out.push(b'\r');
        }
        out.push(c);
    }
    out
}

#[derive(Debug, PartialEq, Eq)]
pub enum Merged {
    Clean(Vec<u8>),
    /// With conflict markers.
    Conflict(Vec<u8>),
}

/// Three-way merge of texts (callers check [`is_text`] first). The result uses `mine`'s line endings.
pub fn merge3(base: &[u8], mine: &[u8], theirs: &[u8]) -> Merged {
    if mine == theirs {
        return Merged::Clean(mine.to_vec());
    }
    if base == mine {
        return Merged::Clean(theirs.to_vec());
    }
    if base == theirs {
        return Merged::Clean(mine.to_vec());
    }
    let styles = [eol(base), eol(mine), eol(theirs)];
    let crlf = match eol(mine) {
        Eol::Crlf => true,
        Eol::None => styles.contains(&Eol::Crlf) && !styles.contains(&Eol::Lf),
        _ => false,
    };
    let uniform = styles.iter().all(|s| matches!(s, Eol::None | Eol::Lf)) || styles.iter().all(|s| matches!(s, Eol::None | Eol::Crlf));
    let mut opts = diffy::MergeOptions::new();
    opts.set_conflict_style(diffy::ConflictStyle::Diff3);
    if uniform {
        return match opts.merge_bytes(base, mine, theirs) {
            Ok(m) => Merged::Clean(m),
            Err(m) => Merged::Conflict(if crlf { fix_markers(&m) } else { m }),
        };
    }
    // Different line endings on the sides: merge the lines, then write them the way mine are written.
    let (b, m, t) = (to_lf(base), to_lf(mine), to_lf(theirs));
    let (res, clean) = match opts.merge_bytes(&b, &m, &t) {
        Ok(x) => (x, true),
        Err(x) => (x, false),
    };
    let res = if crlf { to_crlf(&res) } else { res };
    if clean { Merged::Clean(res) } else { Merged::Conflict(res) }
}

/// Conflict marker lines are written with LF; in a CRLF file they get CRLF too.
fn fix_markers(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len() + 64);
    for line in b.split_inclusive(|&c| c == b'\n') {
        if is_marker(line) && line.ends_with(b"\n") && !line.ends_with(b"\r\n") {
            out.extend_from_slice(&line[..line.len() - 1]);
            out.extend_from_slice(b"\r\n");
        } else {
            out.extend_from_slice(line);
        }
    }
    out
}

fn is_marker(line: &[u8]) -> bool {
    [b"<<<<<<<", b"|||||||", b"=======", b">>>>>>>"].iter().any(|m| line.starts_with(*m))
}

/// The file still contains conflict markers.
pub fn has_markers(b: &[u8]) -> bool {
    let (mut open, mut close) = (false, false);
    for line in b.split(|&c| c == b'\n') {
        open |= line.starts_with(b"<<<<<<<");
        close |= line.starts_with(b">>>>>>>");
    }
    open && close
}

/// Unified diff of two texts, empty when either side is not text.
pub fn unified(path: &str, old: &[u8], new: &[u8]) -> String {
    if !is_text(old) || !is_text(new) {
        return String::new();
    }
    let (o, n) = (String::from_utf8_lossy(old), String::from_utf8_lossy(new));
    let patch = diffy::create_patch(&o, &n);
    let body = patch.to_string();
    // diffy writes `--- original` / `+++ modified`; name the file instead.
    let mut out = format!("--- a/{path}\n+++ b/{path}\n");
    for line in body.lines().skip_while(|l| l.starts_with("---") || l.starts_with("+++")) {
        out.push_str(line);
        out.push('\n');
    }
    if out.lines().count() <= 2 { String::new() } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_detection() {
        assert!(is_text(b"hello\nworld\n"));
        assert!(is_text("\u{feff}ışık\r\n".as_bytes()));
        assert!(is_text(b""));
        assert!(!is_text(b"a\0b"));
        assert!(!is_text(&[0xFF, 0xFE, b'a', 0]));
        assert!(!is_text(&[0xC3, 0x28]));
        assert!(!is_text(&vec![b'a'; MAX_TEXT + 1]));
    }

    #[test]
    fn clean_merge_keeps_both_sides() {
        let base = b"one\ntwo\nthree\nfour\nfive\n";
        let mine = b"ONE\ntwo\nthree\nfour\nfive\n";
        let theirs = b"one\ntwo\nthree\nfour\nFIVE\n";
        assert_eq!(merge3(base, mine, theirs), Merged::Clean(b"ONE\ntwo\nthree\nfour\nFIVE\n".to_vec()));
    }

    #[test]
    fn crlf_survives_merge_and_conflicts() {
        let base = b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\n";
        let mine = b"ONE\r\ntwo\r\nthree\r\nfour\r\nfive\r\n";
        let theirs = b"one\r\ntwo\r\nthree\r\nfour\r\nFIVE\r\n";
        assert_eq!(merge3(base, mine, theirs), Merged::Clean(b"ONE\r\ntwo\r\nthree\r\nfour\r\nFIVE\r\n".to_vec()));
        // Theirs converted to LF: still a clean merge, written with CRLF.
        let theirs_lf = b"one\ntwo\nthree\nfour\nFIVE\n";
        assert_eq!(merge3(base, mine, theirs_lf), Merged::Clean(b"ONE\r\ntwo\r\nthree\r\nfour\r\nFIVE\r\n".to_vec()));
        let Merged::Conflict(c) = merge3(base, b"uno\r\ntwo\r\nthree\r\nfour\r\nfive\r\n", b"eins\r\ntwo\r\nthree\r\nfour\r\nfive\r\n")
        else {
            panic!("expected a conflict")
        };
        assert!(has_markers(&c));
        for line in c.split_inclusive(|&b| b == b'\n') {
            assert!(line.ends_with(b"\r\n"), "{:?}", String::from_utf8_lossy(line));
        }
    }

    #[test]
    fn overlapping_edits_conflict() {
        let Merged::Conflict(c) = merge3(b"a\nb\nc\n", b"a\nX\nc\n", b"a\nY\nc\n") else { panic!() };
        let s = String::from_utf8(c).unwrap();
        assert!(s.contains("X") && s.contains("Y") && has_markers(s.as_bytes()));
        assert!(!has_markers(b"Title\n=======\n"));
    }

    #[test]
    fn empty_base_for_untracked_collisions() {
        assert!(matches!(merge3(b"", b"mine\n", b"theirs\n"), Merged::Conflict(_)));
        assert_eq!(merge3(b"", b"same\n", b"same\n"), Merged::Clean(b"same\n".to_vec()));
    }

    #[test]
    fn diffs_name_the_file() {
        let d = unified("a.txt", b"x\ny\n", b"x\nz\n");
        assert!(d.starts_with("--- a/a.txt\n+++ b/a.txt\n@@"), "{d}");
        assert!(d.contains("-y\n+z\n"));
        assert_eq!(unified("a.bin", b"\0", b"\x01"), "");
    }
}
