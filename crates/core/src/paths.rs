//! Project paths: relative, `/`-separated, NFC, and safe to create on Windows, macOS and Linux.

use crate::model::{AmbarError, Result};
use std::path::{Component, Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

const MAX_PATH: usize = 1024;
const MAX_SEGMENT: usize = 255;

/// Validates a path in protocol form and returns it in NFC. Never "repairs" anything else.
pub fn normalize(path: &str) -> Result<String> {
    let bad = |why: &str| Err(AmbarError::invalid(format!("Unusable file name {path:?}: {why}")));
    if path.is_empty() {
        return bad("it is empty");
    }
    let path_nfc: String = path.nfc().collect();
    if path_nfc.len() > MAX_PATH {
        return bad("it is too long");
    }
    for (i, seg) in path_nfc.split('/').enumerate() {
        if seg.is_empty() || seg == "." || seg == ".." {
            return bad("it must be relative, without empty, '.' or '..' parts");
        }
        if seg.len() > MAX_SEGMENT {
            return bad("a part of it is too long");
        }
        if seg.chars().any(|c| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\')) {
            return bad("it has a character Windows does not allow");
        }
        if seg.ends_with(' ') || seg.ends_with('.') {
            return bad("a part of it ends in a space or a dot");
        }
        if is_device_name(seg) {
            return bad("it uses a name reserved by Windows");
        }
        if i == 0 && key(seg) == ".ambar" {
            return bad(".ambar is Ambar's own folder");
        }
    }
    Ok(path_nfc)
}

fn is_device_name(seg: &str) -> bool {
    let stem = seg.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    let numbered = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"));
    matches!(numbered, Some("0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"))
}

/// Identity of a path: two paths with the same key are the same file.
pub fn key(path: &str) -> String {
    path.nfc().flat_map(char::to_lowercase).nfc().collect()
}

/// Joins a validated project path to a workspace root.
pub fn to_disk(root: &Path, path: &str) -> PathBuf {
    path.split('/').fold(root.to_path_buf(), |p, seg| p.join(seg))
}

/// Project path of a file on disk below `root`. Lexical: resolves `.` and `..`, does not touch the disk.
pub fn from_disk(root: &Path, file: &Path) -> Result<String> {
    let clean = lexical(file);
    let root = lexical(root);
    let outside = || AmbarError::invalid(format!("{} is outside the workspace {}", file.display(), root.display()));
    let mut rest = clean.components();
    for want in root.components() {
        let got = rest.next().ok_or_else(outside)?;
        let same =
            if cfg!(windows) { key(&got.as_os_str().to_string_lossy()) == key(&want.as_os_str().to_string_lossy()) } else { got == want };
        if !same {
            return Err(outside());
        }
    }
    let mut segs = Vec::new();
    for c in rest {
        match c {
            Component::Normal(s) => {
                segs.push(s.to_str().ok_or_else(|| AmbarError::invalid(format!("{} is not valid Unicode", file.display())))?)
            }
            _ => return Err(outside()),
        }
    }
    normalize(&segs.join("/"))
}

fn lexical(p: &Path) -> PathBuf {
    // `\\?\C:\x` and `C:\x` are the same place.
    let s = p.to_string_lossy();
    let p = match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => p.to_path_buf(),
    };
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_dangerous() {
        for p in [
            "",
            "/etc/passwd",
            "../x",
            "a/../b",
            "a//b",
            "a/",
            "./a",
            "C:/x",
            "a\\b",
            "a/nul",
            "NUL.txt",
            "com1",
            "Com¹.log",
            "a/b.",
            "a/b ",
            "x\0y",
            "a:b",
            ".ambar/state.db",
            ".AMBAR/x",
            "a*b",
            "aux .txt",
        ] {
            assert!(normalize(p).is_err(), "{p:?} must be rejected");
        }
    }

    #[test]
    fn accepts_ordinary() {
        for p in ["a", "Content/Maps/Ana Harita.umap", "a/.ambar/x", ".gitignore", "console.txt", "com10", "ışık/ğ.png", "...a"] {
            assert_eq!(normalize(p).unwrap(), p);
        }
    }

    #[test]
    fn nfc_and_key() {
        assert_eq!(normalize("e\u{301}").unwrap(), "\u{e9}");
        assert_eq!(key("Content/ÉA.uasset"), key("content/e\u{301}a.UASSET"));
    }

    #[test]
    fn disk_round_trip() {
        let root = Path::new(if cfg!(windows) { r"C:\Work\Game" } else { "/work/game" });
        let f = to_disk(root, "Content/A b.uasset");
        assert_eq!(from_disk(root, &f).unwrap(), "Content/A b.uasset");
        assert!(from_disk(root, &root.join("..").join("x")).is_err());
        assert!(from_disk(root, root).is_err());
        #[cfg(windows)]
        {
            assert_eq!(from_disk(root, Path::new(r"c:\work\game\x\..\y.txt")).unwrap(), "y.txt");
            assert_eq!(from_disk(root, Path::new(r"\\?\C:\Work\Game\y.txt")).unwrap(), "y.txt");
            assert!(from_disk(root, Path::new(r"C:\Work\Game2\y.txt")).is_err());
        }
    }
}
