//! `ambar setup`, `ambar setup --remove` and *Install on this computer* in the app (DESIGN §13), Windows only.
//!
//! Copies this program to `~/.ambar/bin`, adds that folder to the user's PATH, puts Ambar in the Start
//! menu and registers `ambar://`. Everything belongs to the current user: no administrator rights.
//! `remove` undoes exactly that; servers, workspaces and settings stay.

use ambar_core::{AmbarError, Result};
use serde_json::Value;
#[cfg(windows)]
use serde_json::json;

/// For tests: a folder that stands in for the user's profile; the registry keys go below a key of
/// their own as well, and Windows is not told about a new PATH.
#[cfg(windows)]
const TEST_ROOT: &str = "AMBAR_SETUP_TEST";

#[cfg(not(windows))]
pub fn run(_remove: bool) -> Result<Value> {
    Err(AmbarError::invalid("`ambar setup` is for Windows.").hint("On macOS and Linux, scripts/install.sh installs Ambar."))
}

/// Whether this very program is the installed one, and whether it could be installed.
#[cfg(not(windows))]
pub fn state() -> (bool, bool) {
    (false, false)
}

#[cfg(windows)]
pub fn run(remove: bool) -> Result<Value> {
    let t = win::Targets::current()?;
    let path = t.exe();
    if remove {
        t.remove()?
    } else {
        t.install(&std::env::current_exe()?)?
    }
    Ok(json!({"path": path, "installed": !remove}))
}

/// From the app. It is refused where `AMBAR_HOME` is set: that is a portable copy or a test, and a
/// click must not change the whole account there. The command still works.
pub fn run_from_app(remove: bool) -> Result<Value> {
    app_may_install(portable())?;
    run(remove)
}

fn app_may_install(portable: bool) -> Result<()> {
    if portable {
        return Err(AmbarError::invalid(
            "This copy of Ambar uses its own folder (AMBAR_HOME is set), so the app does not change the installation.",
        )
        .hint("Run `ambar setup` in a terminal if you want it installed."));
    }
    Ok(())
}

fn portable() -> bool {
    std::env::var_os("AMBAR_HOME").is_some() && std::env::var_os("AMBAR_SETUP_TEST").is_none()
}

/// Whether this very program is the installed one, and whether it could be installed.
#[cfg(windows)]
pub fn state() -> (bool, bool) {
    let Ok(t) = win::Targets::current() else { return (false, false) };
    let installed = std::env::current_exe().is_ok_and(|me| win::same_file(&me, &t.exe()));
    (installed, !installed && !portable())
}

#[cfg(windows)]
pub use win::put_exe;

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::OsStr;
    use std::fs;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, LPARAM, WIN32_ERROR, WPARAM};
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile};
    use windows::Win32::System::Registry::*;
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::Win32::UI::WindowsAndMessaging::{HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE};
    use windows::core::{HSTRING, Interface, PCWSTR};

    /// Every place an installation touches.
    pub struct Targets {
        pub bin: PathBuf,
        /// The Start menu's folder of programs.
        pub programs: PathBuf,
        /// Where a shortcut starts.
        pub home: PathBuf,
        /// Below HKEY_CURRENT_USER.
        pub environment: String,
        pub classes: String,
        /// Tell running programs about the new PATH.
        pub announce: bool,
    }

    fn os_error(what: &str, e: impl std::fmt::Display) -> AmbarError {
        AmbarError::internal(format!("{what}: {e}"))
    }

    impl Targets {
        pub fn current() -> Result<Targets> {
            if let Some(root) = std::env::var_os(TEST_ROOT) {
                return Ok(Self::scratch(Path::new(&root)));
            }
            let var = |n: &str| {
                std::env::var_os(n)
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .ok_or_else(|| AmbarError::internal(format!("{n} is not set")))
            };
            let home = var("USERPROFILE")?;
            Ok(Targets {
                bin: home.join(".ambar").join("bin"),
                programs: var("APPDATA")?.join(r"Microsoft\Windows\Start Menu\Programs"),
                home,
                environment: "Environment".into(),
                classes: r"Software\Classes".into(),
                announce: true,
            })
        }

        /// Everything below `root`, and below one registry key named after it.
        pub fn scratch(root: &Path) -> Targets {
            let name: String =
                root.file_name().unwrap_or_default().to_string_lossy().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
            let key = format!(r"Software\AmbarSetupTest\{name}");
            Targets {
                bin: root.join("bin"),
                programs: root.join("programs"),
                home: root.to_path_buf(),
                environment: format!(r"{key}\Environment"),
                classes: format!(r"{key}\Classes"),
                announce: false,
            }
        }

        pub fn exe(&self) -> PathBuf {
            self.bin.join("ambar.exe")
        }
        fn shortcut(&self) -> PathBuf {
            self.programs.join("Ambar.lnk")
        }
        fn scheme(&self) -> String {
            format!(r"{}\ambar", self.classes)
        }
        /// `%1` is one argument whatever the link contains: the program looks at nothing after it.
        fn command(&self) -> String {
            format!("\"{}\" \"%1\"", self.exe().display())
        }

        pub fn install(&self, from: &Path) -> Result<()> {
            fs::create_dir_all(&self.bin)?;
            put_exe(from, &self.exe())?;
            self.change_path(true)?;
            fs::create_dir_all(&self.programs)?;
            write_shortcut(&self.shortcut(), &self.exe(), &self.home)?;
            let key = Key::create(&self.scheme())?;
            key.set_text("", "URL:Ambar")?;
            key.set_text("URL Protocol", "")?;
            Key::create(&format!(r"{}\DefaultIcon", self.scheme()))?.set_text("", &format!("\"{}\",0", self.exe().display()))?;
            Key::create(&format!(r"{}\shell\open\command", self.scheme()))?.set_text("", &self.command())
        }

        pub fn remove(&self) -> Result<()> {
            self.change_path(false)?;
            // Only our own registration: another copy of Ambar may have taken the links over.
            let ours = Key::open(&format!(r"{}\shell\open\command", self.scheme()))?.map(|k| k.text("")).transpose()?.flatten();
            if ours.as_deref() == Some(self.command().as_str()) {
                delete_tree(&self.scheme())?;
            }
            remove_if_there(&self.shortcut())?;
            clean_old(&self.bin);
            if self.exe().exists() && fs::remove_file(self.exe()).is_err() {
                // It is running (perhaps this very process): out of the way, for Windows to clean up.
                let aside = std::env::temp_dir().join(format!("ambar-removed-{}.exe", crate::gui::rand_hex(4)));
                if fs::rename(self.exe(), &aside).is_err() {
                    fs::rename(self.exe(), old_name(&self.exe()))?;
                }
            }
            // Fails when something else is in it, which is then not ours.
            let _ = fs::remove_dir(&self.bin);
            Ok(())
        }

        fn change_path(&self, add: bool) -> Result<()> {
            let bin = self.bin.display().to_string();
            let key = if add {
                Key::create(&self.environment)?
            } else {
                match Key::open(&self.environment)? {
                    Some(k) => k,
                    None => return Ok(()),
                }
            };
            let old = key.get("Path")?;
            let (kind, bytes) = old.clone().unwrap_or((REG_EXPAND_SZ, Vec::new()));
            if kind != REG_SZ && kind != REG_EXPAND_SZ || bytes.len() % 2 != 0 {
                return Err(AmbarError::internal("The PATH variable in the registry has an unexpected form; it was not changed.").hint(
                    "Correct it under Settings > System > About > Advanced system settings > Environment variables, then try again.",
                ));
            }
            let units: Vec<u16> = units(&bytes);
            // Windows reads up to the first zero; what some installer left behind it is no part of PATH.
            let text = units.split(|u| *u == 0).next().unwrap_or_default();
            let changed = if add { path_with(text, &bin) } else { path_without(text, &bin) };
            let Some(mut new) = changed else { return Ok(()) };
            if new.is_empty() {
                key.delete("Path")?;
            } else {
                new.push(0);
                key.set("Path", kind, &new.iter().flat_map(|u| u.to_le_bytes()).collect::<Vec<u8>>())?;
            }
            if self.announce {
                let what = HSTRING::from("Environment");
                unsafe {
                    SendMessageTimeoutW(
                        HWND_BROADCAST,
                        WM_SETTINGCHANGE,
                        WPARAM(0),
                        LPARAM(what.as_ptr() as isize),
                        SMTO_ABORTIFHUNG,
                        1000,
                        None,
                    );
                }
            }
            Ok(())
        }
    }

    // ───────────────────────────── PATH ─────────────────────────────

    const SEMI: u16 = b';' as u16;

    /// The entries of a PATH as (start, end) in units.
    fn entries(path: &[u16]) -> Vec<(usize, usize)> {
        let mut start = 0;
        path.split(|u| *u == SEMI)
            .map(|e| {
                let r = (start, start + e.len());
                start = r.1 + 1;
                r
            })
            .collect()
    }

    fn is_dir(entry: &[u16], dir: &str) -> bool {
        let e = String::from_utf16_lossy(entry);
        let e = e.trim().trim_matches('"').trim_end_matches('\\');
        // Written with %USERPROFILE% it is the same folder.
        let e = match (e.get(..13), std::env::var("USERPROFILE")) {
            (Some(v), Ok(home)) if v.eq_ignore_ascii_case("%USERPROFILE%") => format!("{home}{}", &e[13..]),
            _ => e.to_string(),
        };
        e.to_lowercase() == dir.trim_end_matches('\\').to_lowercase()
    }

    /// `path` with `dir` at its end; everything else keeps its exact form. None: it is there already.
    pub fn path_with(path: &[u16], dir: &str) -> Option<Vec<u16>> {
        if entries(path).iter().any(|(a, b)| is_dir(&path[*a..*b], dir)) {
            return None;
        }
        let mut out = path.to_vec();
        let closed = path.last() == Some(&SEMI);
        if !path.is_empty() && !closed {
            out.push(SEMI);
        }
        out.extend(dir.encode_utf16());
        // A PATH that ends in a semicolon keeps doing so, and `path_without` gives back the original.
        if closed {
            out.push(SEMI);
        }
        Some(out)
    }

    /// `path` without `dir`. None: it is not there.
    pub fn path_without(path: &[u16], dir: &str) -> Option<Vec<u16>> {
        let mut out = path.to_vec();
        while let Some((a, b)) = entries(&out).into_iter().find(|(a, b)| is_dir(&out[*a..*b], dir)) {
            // With the semicolon after it, or the one before it at the end.
            if b < out.len() {
                out.drain(a..=b);
            } else {
                out.drain(a.saturating_sub(1)..b);
            }
        }
        (out.len() != path.len()).then_some(out)
    }

    // ───────────────────────────── files ─────────────────────────────

    pub fn same_file(a: &Path, b: &Path) -> bool {
        a.canonicalize().is_ok_and(|a| b.canonicalize().is_ok_and(|b| a == b))
    }

    fn old_name(exe: &Path) -> PathBuf {
        exe.with_file_name(format!("ambar.exe.{}.old", crate::gui::rand_hex(4)))
    }

    /// Programs replaced by earlier installations, once nothing runs them any more.
    fn clean_old(bin: &Path) {
        for e in fs::read_dir(bin).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if name.starts_with("ambar.exe.") && (name.ends_with(".old") || name.ends_with(".new")) {
                let _ = fs::remove_file(e.path());
            }
        }
    }

    fn remove_if_there(p: &Path) -> Result<()> {
        match fs::remove_file(p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// A running program cannot be overwritten, but it can be renamed.
    pub fn put_exe(from: &Path, to: &Path) -> Result<()> {
        if same_file(from, to) {
            return Ok(());
        }
        if let Some(dir) = to.parent() {
            clean_old(dir);
        }
        let new = to.with_file_name(format!("ambar.exe.{}.new", crate::gui::rand_hex(4)));
        // Read and written, not copied: the "downloaded from the internet" mark stays behind, which
        // the person has accepted by running this program.
        let copy = || -> std::io::Result<()> {
            let mut out = fs::File::create(&new)?;
            std::io::copy(&mut fs::File::open(from)?, &mut out)?;
            out.sync_all()
        };
        let old = old_name(to);
        let swap = || -> std::io::Result<()> {
            copy()?;
            let had = to.exists();
            if had {
                fs::rename(to, &old)?;
            }
            fs::rename(&new, to).inspect_err(|_| {
                if had {
                    let _ = fs::rename(&old, to);
                }
            })
        };
        if let Err(e) = swap() {
            let _ = fs::remove_file(&new);
            return Err(os_error(&format!("Cannot write {}", to.display()), e)
                .hint("Close Ambar and try again; if it goes on, a virus scanner may be holding the file."));
        }
        let _ = fs::remove_file(&old);
        Ok(())
    }

    fn write_shortcut(lnk: &Path, exe: &Path, dir: &Path) -> Result<()> {
        let (lnk, exe, dir) = (HSTRING::from(lnk), HSTRING::from(exe), HSTRING::from(dir));
        // Its own thread: COM is set up per thread, and callers may have done it differently.
        std::thread::spawn(move || unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&exe)?;
            link.SetWorkingDirectory(&dir)?;
            link.SetIconLocation(&exe, 0)?;
            link.SetDescription(&HSTRING::from("Version control for game teams"))?;
            link.cast::<IPersistFile>()?.Save(&lnk, true)
        })
        .join()
        .map_err(|_| AmbarError::internal("Writing the Start menu shortcut failed."))?
        .map_err(|e| os_error("Cannot write the Start menu shortcut", e))
    }

    // ───────────────────────────── registry ─────────────────────────────

    /// An open key below HKEY_CURRENT_USER.
    pub struct Key(HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            let _ = unsafe { RegCloseKey(self.0) };
        }
    }

    fn check(r: WIN32_ERROR) -> Result<()> {
        if r == ERROR_SUCCESS { Ok(()) } else { Err(os_error("Registry", windows::core::Error::from(r))) }
    }

    fn units(bytes: &[u8]) -> Vec<u16> {
        bytes.as_chunks().0.iter().map(|c| u16::from_le_bytes(*c)).collect()
    }

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain([0]).collect()
    }

    impl Key {
        pub fn create(path: &str) -> Result<Key> {
            let (path, mut h) = (wide(path), HKEY::default());
            let access = KEY_READ | KEY_WRITE;
            check(unsafe {
                RegCreateKeyExW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr()), None, None, REG_OPTION_NON_VOLATILE, access, None, &mut h, None)
            })?;
            Ok(Key(h))
        }

        pub fn open(path: &str) -> Result<Option<Key>> {
            let (path, mut h) = (wide(path), HKEY::default());
            match unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr()), None, KEY_READ | KEY_WRITE, &mut h) } {
                ERROR_FILE_NOT_FOUND => Ok(None),
                r => check(r).map(|()| Some(Key(h))),
            }
        }

        /// Type and bytes, exactly as stored.
        pub fn get(&self, name: &str) -> Result<Option<(REG_VALUE_TYPE, Vec<u8>)>> {
            let name = wide(name);
            let name = PCWSTR(name.as_ptr());
            let (mut kind, mut len) = (REG_VALUE_TYPE::default(), 0u32);
            match unsafe { RegQueryValueExW(self.0, name, None, Some(&mut kind), None, Some(&mut len)) } {
                ERROR_FILE_NOT_FOUND => return Ok(None),
                r => check(r)?,
            }
            let mut buf = vec![0u8; len as usize];
            check(unsafe { RegQueryValueExW(self.0, name, None, Some(&mut kind), Some(buf.as_mut_ptr()), Some(&mut len)) })?;
            buf.truncate(len as usize);
            Ok(Some((kind, buf)))
        }

        pub fn set(&self, name: &str, kind: REG_VALUE_TYPE, bytes: &[u8]) -> Result<()> {
            let name = wide(name);
            check(unsafe { RegSetValueExW(self.0, PCWSTR(name.as_ptr()), None, kind, Some(bytes)) })
        }

        pub fn text(&self, name: &str) -> Result<Option<String>> {
            Ok(self.get(name)?.map(|(_, b)| {
                let units: Vec<u16> = units(&b);
                String::from_utf16_lossy(&units).trim_end_matches('\0').to_string()
            }))
        }

        pub fn set_text(&self, name: &str, value: &str) -> Result<()> {
            self.set(name, REG_SZ, &wide(value).iter().flat_map(|u| u.to_le_bytes()).collect::<Vec<u8>>())
        }

        pub fn delete(&self, name: &str) -> Result<()> {
            let name = wide(name);
            check(unsafe { RegDeleteValueW(self.0, PCWSTR(name.as_ptr())) })
        }
    }

    pub fn delete_tree(path: &str) -> Result<()> {
        let path = wide(path);
        match unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr())) } {
            ERROR_FILE_NOT_FOUND => Ok(()),
            r => check(r),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn utf16(s: &str) -> Vec<u16> {
            s.encode_utf16().collect()
        }

        #[test]
        fn path_ends_at_the_first_zero() {
            let s = Scratch::new();
            let env = Key::create(&s.1.environment).unwrap();
            let bytes = |t: &str| utf16(t).iter().flat_map(|u| u.to_le_bytes()).collect::<Vec<u8>>();
            let bin = s.1.bin.display().to_string();
            // Our folder behind the zero does not count as being there.
            env.set("Path", REG_SZ, &bytes(&format!("C:\\a\0;{bin}\0\0"))).unwrap();
            s.1.change_path(true).unwrap();
            assert_eq!(env.get("Path").unwrap().unwrap(), (REG_SZ, bytes(&format!("C:\\a;{bin}\0"))));
            s.1.change_path(false).unwrap();
            assert_eq!(env.get("Path").unwrap().unwrap(), (REG_SZ, bytes("C:\\a\0")));
        }

        /// A scratch folder and registry key, both removed at the end.
        struct Scratch(PathBuf, Targets);
        impl Scratch {
            fn new() -> Self {
                let root = std::env::temp_dir().join(format!("ambarsetup{}", crate::gui::rand_hex(8)));
                fs::create_dir_all(&root).unwrap();
                let t = Targets::scratch(&root);
                Scratch(root, t)
            }
        }
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
                let key = self.1.environment.strip_suffix(r"\Environment").unwrap();
                assert!(key.starts_with(r"Software\AmbarSetupTest\ambarsetup"));
                let _ = delete_tree(key);
                // The parent too, once it is empty: this call refuses a key with others in it.
                let parent = wide(r"Software\AmbarSetupTest");
                let _ = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(parent.as_ptr())) };
            }
        }

        #[test]
        fn path_edits_keep_everything_else() {
            let bin = r"C:\Users\ç\.ambar\bin";
            for before in ["", r"C:\a", r"C:\a;", r"%X%\b;;C:\c d; ", r#""C:\q;r";C:\a;;"#] {
                let with = path_with(&utf16(before), bin).unwrap();
                let text = String::from_utf16(&with).unwrap();
                assert!(text.starts_with(before) && text.contains(bin), "{text}");
                assert_eq!(path_with(&with, bin), None, "added once only");
                assert_eq!(String::from_utf16(&path_without(&with, bin).unwrap()).unwrap(), before);
                assert_eq!(path_without(&utf16(before), bin), None);
            }
            // Something installed later stays; other spellings of the folder count.
            let s = |p: &str| path_without(&utf16(p), bin).map(|p| String::from_utf16(&p).unwrap());
            assert_eq!(s(r"C:\a;c:\users\Ç\.AMBAR\bin\;C:\z").as_deref(), Some(r"C:\a;C:\z"));
            assert_eq!(s(r"C:\a;C:\Users\ç\.ambar\bin2"), None);
            let home = std::env::var("USERPROFILE").unwrap();
            assert_eq!(path_with(&utf16(r"%userprofile%\.ambar\bin"), &format!(r"{home}\.ambar\bin")), None);
        }

        #[test]
        fn install_and_remove_in_scratch_places() {
            let s = Scratch::new();
            let (root, t) = (&s.0, &s.1);
            let env = Key::create(&t.environment).unwrap();
            // Unterminated on purpose, with a variable: the bytes in front must stay as they are.
            let before: Vec<u8> = utf16(r"%USERPROFILE%\x;C:\ünlü").iter().flat_map(|u| u.to_le_bytes()).collect();
            env.set("Path", REG_EXPAND_SZ, &before).unwrap();
            env.set_text("Other", "1").unwrap();

            let first = root.join("download.exe");
            fs::write(&first, b"version one").unwrap();
            fs::write(root.join("download.exe:Zone.Identifier"), b"[ZoneTransfer]\r\nZoneId=3").unwrap();
            t.install(&first).unwrap();
            assert_eq!(fs::read(t.exe()).unwrap(), b"version one");
            assert!(fs::read(format!("{}:Zone.Identifier", t.exe().display())).is_err(), "no download mark");
            let (kind, bytes) = env.get("Path").unwrap().unwrap();
            assert_eq!(kind, REG_EXPAND_SZ);
            assert!(bytes.starts_with(&before));
            assert_eq!(env.text("Path").unwrap().unwrap(), format!(r"%USERPROFILE%\x;C:\ünlü;{}", t.bin.display()));
            assert!(fs::metadata(t.programs.join("Ambar.lnk")).unwrap().len() > 100);
            let scheme = Key::open(&t.scheme()).unwrap().unwrap();
            assert_eq!(scheme.text("URL Protocol").unwrap().as_deref(), Some(""));
            let command = Key::open(&format!(r"{}\shell\open\command", t.scheme())).unwrap().unwrap();
            assert_eq!(command.text("").unwrap().unwrap(), format!("\"{}\" \"%1\"", t.exe().display()));

            // An update while the installed program runs: open, and not shared for deletion or writing.
            use std::os::windows::fs::OpenOptionsExt;
            let second = root.join("second.exe");
            fs::write(&second, b"version two").unwrap();
            const FILE_SHARE_READ_DELETE: u32 = 1 | 4;
            let running = fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ_DELETE).open(t.exe()).unwrap();
            t.install(&second).unwrap();
            assert_eq!(fs::read(t.exe()).unwrap(), b"version two");
            assert_eq!(env.get("Path").unwrap().unwrap().1, bytes, "PATH is changed once");
            drop(running);
            t.install(&t.exe()).unwrap();
            assert_eq!(fs::read(t.exe()).unwrap(), b"version two", "installing the installed one keeps it");
            assert_eq!(fs::read_dir(&t.bin).unwrap().count(), 1, "no leftovers");

            t.remove().unwrap();
            assert!(!t.bin.exists() && !t.programs.join("Ambar.lnk").exists());
            assert!(Key::open(&t.scheme()).unwrap().is_none());
            assert_eq!(env.text("Path").unwrap().unwrap(), r"%USERPROFILE%\x;C:\ünlü");
            assert_eq!(env.get("Path").unwrap().unwrap().0, REG_EXPAND_SZ);
            assert_eq!(env.text("Other").unwrap().unwrap(), "1");
            t.remove().unwrap();
        }

        #[test]
        fn someone_elses_registration_stays() {
            let s = Scratch::new();
            let t = &s.1;
            let exe = s.0.join("a.exe");
            fs::write(&exe, b"x").unwrap();
            t.install(&exe).unwrap();
            assert_eq!(Key::open(&t.environment).unwrap().unwrap().text("Path").unwrap().unwrap(), t.bin.display().to_string());
            let command = format!(r"{}\shell\open\command", t.scheme());
            Key::open(&command).unwrap().unwrap().set_text("", "\"D:\\other\\ambar.exe\" \"%1\"").unwrap();
            fs::write(t.bin.join("notes.txt"), b"mine").unwrap();
            t.remove().unwrap();
            assert!(Key::open(&command).unwrap().is_some());
            assert!(t.bin.join("notes.txt").exists() && !t.exe().exists());
            assert!(Key::open(&t.environment).unwrap().unwrap().get("Path").unwrap().is_none(), "the value we made is gone");
        }

        #[test]
        fn an_odd_path_is_left_alone() {
            let s = Scratch::new();
            let key = Key::create(&s.1.environment).unwrap();
            key.set("Path", REG_BINARY, &[1, 2, 3]).unwrap();
            assert!(s.1.change_path(true).is_err());
            assert_eq!(key.get("Path").unwrap().unwrap(), (REG_BINARY, vec![1, 2, 3]));
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_portable_copy_is_refused() {
        assert!(super::app_may_install(true).is_err());
        assert!(super::app_may_install(false).is_ok());
    }
}
