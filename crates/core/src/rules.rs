//! What to ignore and what to lock, per engine. This replaces Perforce's typemap and P4IGNORE.

use crate::model::{AmbarError, Engine, Result};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::path::Path;

/// Binary formats no merge tool understands.
const BINARIES: &[&str] = &[
    // models and scenes
    "fbx", "blend", "max", "ma", "mb", "3ds", "c4d", "obj", "gltf", "glb", "abc", "usd", "usdc", "usdz", "ztl", "zpr", "spp", "sbs",
    "sbsar", "hip", "hipnc", "skp", "vdb", "ply", "stl", // images
    "psd", "psb", "kra", "xcf", "ai", "aseprite", "ase", "clip", "png", "jpg", "jpeg", "tga", "tif", "tiff", "bmp", "gif", "exr", "hdr",
    "dds", "webp", "ico", "icns", "ktx", "ktx2", // audio and video
    "wav", "mp3", "ogg", "flac", "aif", "aiff", "opus", "bank", "bnk", "wem", "mp4", "mov", "avi", "mkv", "webm", "bk2", "ogv",
    // fonts, documents, archives, libraries
    "ttf", "otf", "woff", "woff2", "pdf", "docx", "xlsx", "pptx", "zip", "7z", "rar", "gz", "tar", "dll", "exe", "lib", "pdb", "so",
    "dylib", "a", "bin", "dat", "db", "aar", "jar", "apk",
];

pub fn lock_patterns(engine: Engine) -> Vec<String> {
    let own: &[&str] = match engine {
        Engine::Unreal => &["uasset", "umap", "ubulk", "uexp", "locres"],
        Engine::Unity => &["unity", "prefab", "unitypackage", "cubemap", "terrainlayer", "lighting", "giparams"],
        Engine::Godot => &["scn", "res"],
        Engine::Other => &[],
    };
    own.iter().chain(BINARIES).map(|e| format!("*.{e}")).collect()
}

pub fn ignore_file(engine: Engine) -> String {
    let own = match engine {
        Engine::Unreal => {
            "# Unreal Engine: everything here is rebuilt by the editor or the compiler\n\
             Binaries/\nDerivedDataCache/\nIntermediate/\nSaved/\n/Build/*/FileOpenOrder/\n*.sln\n*.slnx\n*.uprojectdirs.user\n"
        }
        Engine::Unity => {
            "# Unity: everything here is rebuilt by the editor\n\
             /[Ll]ibrary/\n/[Tt]emp/\n/[Oo]bj/\n/[Bb]uild/\n/[Bb]uilds/\n/[Ll]ogs/\n/[Uu]ser[Ss]ettings/\n/[Mm]emoryCaptures/\n/[Rr]ecordings/\n\
             *.csproj\n*.sln\n*.slnx\n*.unityproj\n*.pidb\n*.booproj\n/[Aa]ssets/[Ss]treamingAssets/aa/\n"
        }
        Engine::Godot => {
            "# Godot: everything here is rebuilt by the editor\n.godot/\n.import/\n.mono/\ndata_*/\nmono_crash.*.json\n*.translation\n"
        }
        Engine::Other => "",
    };
    format!(
        "# Files Ambar leaves alone. Same syntax as .gitignore.\n{own}\n# Tools\n.vs/\n.vscode/\n.idea/\n*.suo\n*.user\n__pycache__/\nnode_modules/\n\n\
         # Leftovers\n*.tmp\n*.blend[1-9]\n*.autosave\n~$*\n.DS_Store\nThumbs.db\ndesktop.ini\n\n\
         # Secrets: never share these\n.env\n.env.*\n!.env.example\n*.keystore\n*.jks\n*.pem\n*.p12\n"
    )
}

/// The engine of the game project in `root`, or else in a folder directly inside it: people share
/// `Game/` and let the editor create `Game/MyProject/`. Returns that folder's name, empty for `root`.
pub fn find_engine(root: &Path) -> (Engine, String) {
    let here = detect_engine(root);
    if here != Engine::Other {
        return (here, String::new());
    }
    let mut dirs: Vec<String> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        // Not through links: the caller writes there.
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.starts_with('.'))
        .collect();
    dirs.sort();
    for d in dirs {
        let e = detect_engine(&root.join(&d));
        if e != Engine::Other {
            return (e, d);
        }
    }
    (Engine::Other, String::new())
}

/// `text` with the ignore lines of `engine` that it lacks, or None if it has them all.
pub fn add_ignores(text: &str, engine: Engine) -> Option<String> {
    let have: std::collections::HashSet<&str> = text.lines().map(str::trim).collect();
    let template = ignore_file(engine);
    let missing: Vec<&str> =
        template.lines().filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('!') && !have.contains(l)).collect();
    if missing.is_empty() {
        return None;
    }
    let gap = if text.is_empty() || text.ends_with('\n') { "" } else { "\n" };
    Some(format!("{text}{gap}\n# Added by Ambar for this engine\n{}\n", missing.join("\n")))
}

/// The engine of the game project directly in `root`.
pub fn detect_engine(root: &Path) -> Engine {
    if root.join("project.godot").is_file() {
        return Engine::Godot;
    }
    if root.join("ProjectSettings/ProjectVersion.txt").is_file() {
        return Engine::Unity;
    }
    let unreal = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| Path::new(&e.file_name()).extension().is_some_and(|x| x.eq_ignore_ascii_case("uproject")));
    if unreal { Engine::Unreal } else { Engine::Other }
}

/// Decides which files need a lock.
pub struct LockRules(Gitignore);

impl LockRules {
    pub fn new(patterns: &[String]) -> Result<Self> {
        let bad = |e: ignore::Error| AmbarError::invalid(format!("bad lock pattern: {e}"));
        let mut b = GitignoreBuilder::new("");
        b.case_insensitive(true).map_err(bad)?;
        for p in patterns {
            b.add_line(None, p).map_err(bad)?;
        }
        Ok(Self(b.build().map_err(bad)?))
    }
    pub fn lockable(&self, path: &str) -> bool {
        self.0.matched_path_or_any_parents(path, false).is_ignore()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_parse_and_match() {
        for e in [Engine::Unreal, Engine::Unity, Engine::Godot, Engine::Other] {
            let r = LockRules::new(&lock_patterns(e)).unwrap();
            assert!(r.lockable("Art/Hero.PSD"));
            assert!(!r.lockable("Source/Hero.cpp"));
            let mut b = GitignoreBuilder::new("");
            for l in ignore_file(e).lines() {
                b.add_line(None, l).unwrap();
            }
            let ig = b.build().unwrap();
            assert!(ig.matched_path_or_any_parents(".env", false).is_ignore());
            assert!(!ig.matched_path_or_any_parents(".env.example", false).is_ignore());
        }
        let ue = LockRules::new(&lock_patterns(Engine::Unreal)).unwrap();
        assert!(ue.lockable("Content/Maps/Main.umap") && !ue.lockable("Game.uproject"));
        let godot = LockRules::new(&lock_patterns(Engine::Godot)).unwrap();
        assert!(!godot.lockable("main.tscn"));
        assert!(!LockRules::new(&[]).unwrap().lockable("a.png"));
    }

    #[test]
    fn engine_is_found_one_folder_down() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(find_engine(d.path()), (Engine::Other, String::new()));
        std::fs::create_dir_all(d.path().join("Docs")).unwrap();
        std::fs::create_dir_all(d.path().join("MyProject")).unwrap();
        std::fs::write(d.path().join("MyProject/MyProject.uproject"), "{}").unwrap();
        assert_eq!(find_engine(d.path()), (Engine::Unreal, "MyProject".to_string()));
        std::fs::write(d.path().join("project.godot"), "").unwrap();
        assert_eq!(find_engine(d.path()), (Engine::Godot, String::new()));
    }

    #[test]
    fn missing_ignores_are_added_once() {
        let t = add_ignores("Saved/\nmine/", Engine::Unreal).unwrap();
        assert!(t.starts_with("Saved/\nmine/\n") && t.matches("Saved/").count() == 1 && t.contains("DerivedDataCache/"));
        assert_eq!(add_ignores(&t, Engine::Unreal), None);
    }

    #[test]
    fn exceptions_can_be_carved_out() {
        let r = LockRules::new(&["*.png".into(), "!Docs/**".into()]).unwrap();
        assert!(r.lockable("Content/a.png") && !r.lockable("Docs/a.png"));
    }
}
