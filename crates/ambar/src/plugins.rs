//! Engine plugins, embedded from `/plugins`, and `ambar plugin install`.

use ambar_core::model::Engine;
use ambar_core::{AmbarError, Code, Result};
use include_dir::{Dir, DirEntry, include_dir};
use std::path::{Path, PathBuf};

static PLUGINS: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/../../plugins");

/// Build artefacts the editor recreates; never shipped, removed on reinstall.
const ARTEFACTS: &[&str] = &["Binaries", "Intermediate"];

/// Where each engine expects the plugin, relative to the project root.
pub fn target(engine: Engine) -> Option<&'static str> {
    match engine {
        Engine::Unreal => Some("Plugins/AmbarSourceControl"),
        Engine::Unity => Some("Packages/com.ambar.versioncontrol"),
        Engine::Godot => Some("addons/ambar"),
        Engine::Other => None,
    }
}

/// The plugin's own folder inside `/plugins` (READMEs beside it are not installed).
fn source(engine: Engine) -> Option<&'static Dir<'static>> {
    let name = match engine {
        Engine::Unreal => "unreal/AmbarSourceControl",
        Engine::Unity => "unity/com.ambar.versioncontrol",
        Engine::Godot => "godot/addons/ambar",
        Engine::Other => return None,
    };
    PLUGINS.get_dir(name)
}

pub fn next_step(engine: Engine) -> &'static str {
    match engine {
        Engine::Unreal => {
            "Restart the Unreal Editor and say yes when it offers to build the plugin (needs Visual Studio; \
             Blueprint-only projects: use the prebuilt zip from the releases page). Then click Revision Control \
             (bottom right) > Connect to Revision Control, choose Ambar and click Accept Settings."
        }
        Engine::Unity => "Switch to Unity, wait for the import, then open Window > Ambar.",
        Engine::Godot => "In Godot open Project > Project Settings > Plugins and enable Ambar.",
        Engine::Other => "",
    }
}

/// Refuses when `path`, or a folder between `root` and it, is a link (symlink or junction): a
/// project holds files from other people, and a link could point a write anywhere on this computer.
pub(crate) fn refuse_links(root: &Path, path: &Path) -> Result<()> {
    let rel = path.strip_prefix(root).map_err(|_| AmbarError::internal(format!("{} is outside {}", path.display(), root.display())))?;
    let mut at = root.to_path_buf();
    for c in rel.components() {
        at.push(c);
        match std::fs::symlink_metadata(&at) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(AmbarError::new(Code::Forbidden, format!("{} is a link; Ambar does not write through links.", at.display()))
                    .hint("Replace the link with a real folder or file, then run this again."));
            }
            Ok(_) => {}
            // Nothing there yet, so nothing below it either.
            Err(_) => break,
        }
    }
    Ok(())
}

fn is_artefact(rel: &Path) -> bool {
    // Matched anywhere in the path; plugin sources never use these folder names for anything else.
    rel.components().any(|c| ARTEFACTS.iter().any(|a| c.as_os_str().eq_ignore_ascii_case(a)))
}

fn files<'a>(dir: &'a Dir<'a>, out: &mut Vec<&'a include_dir::File<'a>>) {
    for e in dir.entries() {
        match e {
            DirEntry::Dir(d) => files(d, out),
            DirEntry::File(f) => out.push(f),
        }
    }
}

pub fn is_installed(root: &Path, engine: Engine) -> bool {
    target(engine).is_some_and(|t| root.join(t).is_dir())
}

/// Copies the plugin into `root`. Writes only below the plugin's own folder.
pub fn install(root: &Path, engine: Engine) -> Result<(Vec<PathBuf>, String)> {
    let (Some(dest_rel), Some(src)) = (target(engine), source(engine)) else {
        return Err(AmbarError::invalid("No engine detected here, so there is no plugin to install.")
            .hint("Run this in the project folder, or pass --engine unreal|unity|godot."));
    };
    let mut list = Vec::new();
    files(src, &mut list);
    let list: Vec<_> = list.into_iter().filter(|f| !is_artefact(f.path())).collect();
    if list.is_empty() {
        return Err(AmbarError::new(Code::NotFound, "This build of Ambar does not include that engine plugin.")
            .hint("Download the plugin from the Ambar releases page."));
    }
    let dest = root.join(dest_rel);
    refuse_links(root, &dest)?;
    for a in ARTEFACTS {
        let old = dest.join(a);
        refuse_links(root, &old)?;
        if old.is_dir() {
            std::fs::remove_dir_all(&old)?;
        }
    }
    let mut written = Vec::new();
    for f in list {
        let rel = f.path().strip_prefix(src.path()).unwrap_or(f.path());
        let to = dest.join(rel);
        refuse_links(root, &to)?;
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if std::fs::read(&to).ok().as_deref() != Some(f.contents()) {
            if to.exists() {
                make_writable(&to);
            }
            std::fs::write(&to, f.contents())?;
            written.push(to);
        }
    }
    Ok((written, next_step(engine).to_string()))
}

fn make_writable(p: &Path) {
    if let Ok(meta) = std::fs::metadata(p) {
        let mut perm = meta.permissions();
        if perm.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perm.set_readonly(false);
            let _ = std::fs::set_permissions(p, perm);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn targets_and_artefacts() {
        assert_eq!(target(Engine::Unreal), Some("Plugins/AmbarSourceControl"));
        assert_eq!(target(Engine::Other), None);
        assert!(is_artefact(Path::new("unreal/Binaries/Win64/x.dll")));
        assert!(is_artefact(Path::new("unreal/intermediate/x")));
        assert!(!is_artefact(Path::new("unreal/Source/Binaries.cpp")));
    }

    #[test]
    fn install_writes_only_its_folder() {
        let tmp = std::env::temp_dir().join(format!("ambar-plugin-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("keep.txt"), "x").unwrap();
        for engine in [Engine::Unreal, Engine::Unity, Engine::Godot] {
            match install(&tmp, engine) {
                Ok((written, next)) => {
                    assert!(!next.is_empty());
                    let dest = tmp.join(target(engine).unwrap());
                    assert!(written.iter().all(|w| w.starts_with(&dest)));
                    // Idempotent: nothing changes the second time.
                    assert!(install(&tmp, engine).unwrap().0.is_empty());
                }
                // The plugin sources may not exist yet in this checkout.
                Err(e) => assert_eq!(e.code, Code::NotFound),
            }
        }
        assert_eq!(std::fs::read_to_string(tmp.join("keep.txt")).unwrap(), "x");
        assert!(install(&tmp, Engine::Other).is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn never_writes_through_links() {
        let tmp = std::env::temp_dir().join(format!("ambar-links-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let (root, elsewhere) = (tmp.join("proj"), tmp.join("elsewhere"));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        assert!(refuse_links(&root, &root.join("a/b/c.txt")).is_ok());
        if !make_dir_link(&elsewhere, &root.join("Plugins")) {
            eprintln!("cannot create a link here; skipped");
            let _ = std::fs::remove_dir_all(&tmp);
            return;
        }
        let e = refuse_links(&root, &root.join("Plugins/AmbarSourceControl/x.uplugin")).unwrap_err();
        assert_eq!(e.code, Code::Forbidden);
        if source(Engine::Unreal).is_some() {
            assert_eq!(install(&root, Engine::Unreal).unwrap_err().code, Code::Forbidden);
        }
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A directory symlink, or on Windows a junction when symlinks need privileges.
    pub(crate) fn make_dir_link(target: &Path, link: &Path) -> bool {
        #[cfg(windows)]
        {
            if std::os::windows::fs::symlink_dir(target, link).is_ok() {
                return true;
            }
            let mklink = crate::net::system_exe("cmd");
            std::process::Command::new(mklink).args(["/C", "mklink", "/J"]).arg(link).arg(target).output().is_ok_and(|o| o.status.success())
        }
        #[cfg(not(windows))]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
    }
}
