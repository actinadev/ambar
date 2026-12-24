//! `ambar ai setup`: tells AI coding agents about Ambar (MCP config + AGENTS.md section).
//!
//! Idempotent, and never touches anything outside its own entries and marked section.

use ambar_core::{AmbarError, Result};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const START: &str = "<!-- ambar:start -->";
const END: &str = "<!-- ambar:end -->";

pub const AGENT_GUIDE: &str = "## Version control: Ambar

This project uses Ambar, not git. Use the `ambar_*` MCP tools (or the `ambar` CLI with `--json`).

- Binary assets (.uasset, .umap, .fbx, .png, .prefab …) are read-only until checked out. Call
  `ambar_checkout` before changing one; never clear the read-only flag yourself.
- If checkout reports `locked`, someone else is working on that file: tell the user, do not work around it.
- Text files (code, configs) are always writable; just edit them.
- New and deleted files are picked up automatically; there is no `add`.
- `ambar_status` shows your changes; `ambar_submit` with a clear message shares them and releases locks.
- Run `ambar_sync` before starting and resolve conflicts with `ambar_resolve`.
- Overwritten work goes to the trash: `ambar_restore` lists and restores it.
- Do not submit unless the user asked you to.
";

fn section() -> String {
    format!("{START}\n{AGENT_GUIDE}{END}\n")
}

/// Replaces the marked section or appends it. Returns the new text, or None when nothing changes.
fn upsert_section(old: &str) -> Option<String> {
    let new = match (old.find(START), old.find(END)) {
        (Some(s), Some(e)) if e > s => {
            let mut end = e + END.len();
            if old[end..].starts_with("\r\n") {
                end += 2;
            } else if old[end..].starts_with('\n') {
                end += 1;
            }
            format!("{}{}{}", &old[..s], section(), &old[end..])
        }
        _ if old.trim().is_empty() => section(),
        _ => {
            let sep = if old.ends_with("\n\n") {
                ""
            } else if old.ends_with('\n') {
                "\n"
            } else {
                "\n\n"
            };
            format!("{old}{sep}{}", section())
        }
    };
    (new != old).then_some(new)
}

fn merge_mcp(path: &Path) -> Result<Option<String>> {
    let mut doc: Value = match std::fs::read_to_string(path) {
        Ok(s) if s.trim().is_empty() => json!({}),
        Ok(s) => serde_json::from_str(&s).map_err(|e| {
            AmbarError::invalid(format!("{} is not valid JSON ({e}); left it untouched.", path.display()))
                .hint("Fix or delete the file, then run `ambar ai setup` again.")
        })?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(e.into()),
    };
    let Some(obj) = doc.as_object_mut() else {
        return Err(AmbarError::invalid(format!("{} does not contain a JSON object; left it untouched.", path.display())));
    };
    let servers = obj.entry("mcpServers").or_insert_with(|| json!({}));
    let Some(servers) = servers.as_object_mut() else {
        return Err(AmbarError::invalid(format!("mcpServers in {} is not an object; left it untouched.", path.display())));
    };
    let want = json!({"command": "ambar", "args": ["mcp"]});
    if servers.get("ambar") == Some(&want) {
        return Ok(None);
    }
    servers.insert("ambar".into(), want);
    Ok(Some(serde_json::to_string_pretty(&doc)? + "\n"))
}

fn imports_agents(claude: &str) -> bool {
    claude.lines().any(|l| l.trim() == "@AGENTS.md" || l.trim() == "@./AGENTS.md")
}

/// Writes the files for `root`; returns the ones that changed. All inputs are checked before anything is written.
pub fn setup(root: &Path) -> Result<Vec<PathBuf>> {
    for f in [".mcp.json", ".cursor/mcp.json", "AGENTS.md", "CLAUDE.md"] {
        crate::plugins::refuse_links(root, &root.join(f))?;
    }
    let mut plan: Vec<(PathBuf, String)> = Vec::new();

    let mcp = root.join(".mcp.json");
    if let Some(s) = merge_mcp(&mcp)? {
        plan.push((mcp, s));
    }
    if root.join(".cursor").is_dir() {
        let cursor = root.join(".cursor").join("mcp.json");
        if let Some(s) = merge_mcp(&cursor)? {
            plan.push((cursor, s));
        }
    }

    let agents = root.join("AGENTS.md");
    let old = read_or_empty(&agents)?;
    if let Some(s) = upsert_section(&old) {
        plan.push((agents, s));
    }

    let claude = root.join("CLAUDE.md");
    if claude.exists() {
        let old = read_or_empty(&claude)?;
        if !imports_agents(&old)
            && let Some(s) = upsert_section(&old)
        {
            plan.push((claude, s));
        }
    } else {
        plan.push((claude, "@AGENTS.md\n".into()));
    }

    for (path, content) in &plan {
        std::fs::write(path, content)?;
    }
    Ok(plan.into_iter().map(|(p, _)| p).collect())
}

fn read_or_empty(p: &Path) -> Result<String> {
    match std::fs::read_to_string(p) {
        Ok(s) => Ok(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ambar-ai-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn idempotent_and_preserving() {
        let d = tmp("idem");
        std::fs::write(d.join(".mcp.json"), r#"{"mcpServers":{"other":{"command":"x"}},"keep":1}"#).unwrap();
        std::fs::write(d.join("AGENTS.md"), "# Mine\n\nHello").unwrap();
        std::fs::create_dir(d.join(".cursor")).unwrap();
        let first = setup(&d).unwrap();
        assert_eq!(first.len(), 4);
        let mcp: Value = serde_json::from_str(&std::fs::read_to_string(d.join(".mcp.json")).unwrap()).unwrap();
        assert_eq!(mcp["keep"], 1);
        assert_eq!(mcp["mcpServers"]["other"]["command"], "x");
        assert_eq!(mcp["mcpServers"]["ambar"]["args"][0], "mcp");
        let agents = std::fs::read_to_string(d.join("AGENTS.md")).unwrap();
        assert!(agents.starts_with("# Mine\n\nHello\n\n<!-- ambar:start -->"));
        assert_eq!(std::fs::read_to_string(d.join("CLAUDE.md")).unwrap(), "@AGENTS.md\n");
        assert!(setup(&d).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn claude_md_rules_and_bad_json() {
        let d = tmp("claude");
        std::fs::write(d.join("CLAUDE.md"), "# Notes\n").unwrap();
        setup(&d).unwrap();
        assert!(std::fs::read_to_string(d.join("CLAUDE.md")).unwrap().contains(START));
        assert!(!d.join(".cursor").exists());

        let d2 = tmp("claude2");
        std::fs::write(d2.join("CLAUDE.md"), "@AGENTS.md\nmore\n").unwrap();
        setup(&d2).unwrap();
        assert_eq!(std::fs::read_to_string(d2.join("CLAUDE.md")).unwrap(), "@AGENTS.md\nmore\n");

        let d3 = tmp("bad");
        std::fs::write(d3.join(".mcp.json"), "{ nope").unwrap();
        assert!(setup(&d3).is_err());
        assert_eq!(std::fs::read_to_string(d3.join(".mcp.json")).unwrap(), "{ nope");
        assert!(!d3.join("AGENTS.md").exists());
        for d in [d, d2, d3] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[test]
    fn refuses_links() {
        let d = tmp("link");
        let elsewhere = tmp("link-target");
        if !crate::plugins::tests::make_dir_link(&elsewhere, &d.join(".cursor")) {
            return;
        }
        assert_eq!(setup(&d).unwrap_err().code, ambar_core::Code::Forbidden);
        assert!(!d.join("AGENTS.md").exists() && std::fs::read_dir(&elsewhere).unwrap().count() == 0);
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&elsewhere);
    }

    #[test]
    fn section_is_replaced_in_place() {
        let old = format!("a\n{START}\nold\n{END}\nb\n");
        let new = upsert_section(&old).unwrap();
        assert!(new.starts_with("a\n<!-- ambar:start -->\n## Version control"));
        assert!(new.ends_with("<!-- ambar:end -->\nb\n"));
        assert!(upsert_section(&new).is_none());
    }
}
