//! Embeds the Windows resources (icon, version, manifest) without the Windows SDK: a `.res` file is
//! simple enough to write by hand, and the linker takes it as it is.

use std::path::Path;

fn main() {
    // The plugins and the GUI are embedded with include_dir!, which cannot tell Cargo to watch them.
    println!("cargo:rerun-if-changed=../../plugins");
    println!("cargo:rerun-if-changed=gui");
    println!("cargo:rerun-if-changed=assets");
    println!("cargo:rerun-if-changed=build.rs");
    let is = |var: &str, want: &str| std::env::var(var).is_ok_and(|v| v == want);
    if is("CARGO_CFG_TARGET_OS", "windows") {
        if is("CARGO_CFG_TARGET_ENV", "msvc") {
            let out = Path::new(&std::env::var("OUT_DIR").unwrap()).join("ambar.res");
            std::fs::write(&out, resources()).unwrap();
            println!("cargo:rustc-link-arg-bins={}", out.display());
            // The main thread gets 1 MiB on Windows and 8 elsewhere; clap needs more than one for this many
            // commands in a debug build.
            println!("cargo:rustc-link-arg-bins=/STACK:8388608");
        } else {
            // Works without: no icon, and an older start-up path instead of the manifest's console policy.
            println!("cargo:warning=no icon and manifest are embedded for this toolchain");
        }
    }
}

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;
const RT_MANIFEST: u16 = 24;

fn resources() -> Vec<u8> {
    let mut res = Vec::new();
    // Marks the file as 32-bit resources.
    entry(&mut res, 0, 0, 0, &[]);
    entry(&mut res, RT_MANIFEST, 1, 0x0409, include_bytes!("assets/ambar.manifest"));
    entry(&mut res, RT_VERSION, 1, 0x0409, &version_info());
    let ico = std::fs::read("assets/ambar.ico").unwrap();
    let count = u16::from_le_bytes([ico[4], ico[5]]);
    // The group is the .ico directory with resource ids in place of file offsets.
    let mut group = ico[..6].to_vec();
    for i in 0..count {
        let e = &ico[6 + 16 * i as usize..][..16];
        let (size, at) = (dword(&e[8..]), dword(&e[12..]));
        entry(&mut res, RT_ICON, i + 1, 0x0409, &ico[at..at + size]);
        group.extend_from_slice(&e[..12]);
        group.extend_from_slice(&(i + 1).to_le_bytes());
    }
    entry(&mut res, RT_GROUP_ICON, 1, 0x0409, &group);
    res
}

fn dword(b: &[u8]) -> usize {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize
}

/// One RESOURCEHEADER with numeric type and name, and its data.
fn entry(res: &mut Vec<u8>, kind: u16, id: u16, lang: u16, data: &[u8]) {
    res.extend_from_slice(&(data.len() as u32).to_le_bytes());
    res.extend_from_slice(&32u32.to_le_bytes());
    for v in [0xFFFF, kind, 0xFFFF, id] {
        res.extend_from_slice(&v.to_le_bytes());
    }
    res.extend_from_slice(&0u32.to_le_bytes()); // data version
    let flags: u16 = if kind == 0 { 0 } else { 0x1030 };
    res.extend_from_slice(&flags.to_le_bytes());
    res.extend_from_slice(&lang.to_le_bytes());
    res.extend_from_slice(&[0; 8]); // version, characteristics
    res.extend_from_slice(data);
    pad(res);
}

fn pad(b: &mut Vec<u8>) {
    while !b.len().is_multiple_of(4) {
        b.push(0);
    }
}

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

/// One node of the VERSIONINFO tree.
fn node(key: &str, text: bool, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![0; 2];
    let len = if text { value.len() / 2 } else { value.len() } as u16;
    b.extend_from_slice(&len.to_le_bytes());
    b.extend_from_slice(&u16::from(text).to_le_bytes());
    b.extend_from_slice(&wide(key));
    pad(&mut b);
    b.extend_from_slice(value);
    for c in children {
        pad(&mut b);
        b.extend_from_slice(c);
    }
    let len = b.len() as u16;
    b[..2].copy_from_slice(&len.to_le_bytes());
    b
}

fn version_info() -> Vec<u8> {
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let part = |n: &str| std::env::var(format!("CARGO_PKG_VERSION_{n}")).unwrap().parse::<u32>().unwrap_or(0);
    let (high, low) = (part("MAJOR") << 16 | part("MINOR"), part("PATCH") << 16);
    let fixed: Vec<u8> = [0xFEEF_04BD, 0x0001_0000, high, low, high, low, 0x3F, 0, 0x0004_0004, 1, 0, 0, 0]
        .iter()
        .flat_map(|v: &u32| v.to_le_bytes())
        .collect();
    // Windows shows the description as the program's name (Task Manager, notifications).
    let strings: Vec<Vec<u8>> = [
        ("CompanyName", "Ambar"),
        ("FileDescription", "Ambar"),
        ("FileVersion", &version),
        ("InternalName", "ambar"),
        ("LegalCopyright", "MIT License"),
        ("OriginalFilename", "ambar.exe"),
        ("ProductName", "Ambar"),
        ("ProductVersion", &version),
    ]
    .iter()
    .map(|(k, v)| node(k, true, &wide(v), &[]))
    .collect();
    let table = node("040904B0", true, &[], &strings);
    let translation: Vec<u8> = [0x0409u16, 0x04B0].iter().flat_map(|v| v.to_le_bytes()).collect();
    node(
        "VS_VERSION_INFO",
        false,
        &fixed,
        &[node("StringFileInfo", true, &[], &[table]), node("VarFileInfo", true, &[], &[node("Translation", false, &translation, &[])])],
    )
}
