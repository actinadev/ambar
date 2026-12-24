//! `ambar mcp`: a Model Context Protocol server over stdio (newline-delimited JSON-RPC 2.0).
//!
//! stdout carries protocol messages only. Tools map onto `ops::dispatch`; agents cannot force-unlock,
//! revoke users or change lock rules through here. Each tool takes exactly the arguments its schema
//! declares, so op options like `force` or `offline` cannot be slipped in.

use crate::ops::{self, OpCtx};
use ambar_core::AmbarError;
use serde_json::{Map, Value, json};
use std::io::{BufRead, Write};
use std::path::PathBuf;

const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// Longest list an agent gets back in one answer; the rest is counted.
const CAP: usize = 200;
/// Most text (diffs) in one answer, over all files together.
const TEXT_CAP: usize = 60_000;
/// Most changes `ambar_history` lists at once.
const HISTORY_CAP: u64 = 100;

const INSTRUCTIONS: &str = "Ambar is the version control of this game project (not git).
- Binary assets are read-only until checked out: call ambar_checkout before editing one. Never clear the read-only flag yourself.
- If checkout fails with code `locked`, a teammate is editing that file: tell the user, do not work around it.
- Text files are always writable. New and deleted files are detected automatically (no add step).
- ambar_status shows local changes, your locks, others' locks and incoming changes.
- ambar_sync gets teammates' work; on conflicts use ambar_resolve (mine|theirs|merged).
- ambar_submit shares changes with a message and releases your locks. Submit only when the user asks.
- Overwritten or reverted work is kept: ambar_restore lists and restores it.
- Errors come back as JSON with `code` and `hint`; follow the hint.
- Paths are relative to the workspace root; `dir` selects the workspace (default: the current folder).";

struct Tool {
    name: &'static str,
    description: &'static str,
    schema: Value,
    read_only: bool,
    destructive: bool,
}

fn paths_schema(desc: &str) -> Value {
    json!({"type": "array", "items": {"type": "string"}, "description": desc})
}

fn obj(props: Value, required: &[&str]) -> Value {
    let mut p = props;
    p.as_object_mut().unwrap().insert(
        "dir".into(),
        json!({"type": "string", "description": "Workspace folder (absolute). Default: the server's current folder."}),
    );
    json!({"type": "object", "properties": p, "required": required, "additionalProperties": false})
}

fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "ambar_status",
            description: "Local changes, files you have checked out, other people's locks and incoming changes. Start here.",
            schema: obj(json!({"paths": paths_schema("Limit to these files or folders.")}), &[]),
            read_only: true,
            destructive: false,
        },
        Tool {
            name: "ambar_files",
            description: "Find tracked files by path (case-insensitive substring, or a glob with *), with their state and who holds their lock. Paged.",
            schema: obj(
                json!({
                    "filter": {"type": "string", "description": "Part of the path, e.g. \"Hero\" or \"Content/*.uasset\"."},
                    "limit": {"type": "integer", "description": "At most this many (default 100, max 200)."},
                    "offset": {"type": "integer", "description": "Skip this many (paging)."}
                }),
                &[],
            ),
            read_only: true,
            destructive: false,
        },
        Tool {
            name: "ambar_checkout",
            description: "Check out (lock and make writable) files before editing them. Required for binary assets; fails with code `locked` if a teammate holds the lock.",
            schema: obj(json!({"paths": paths_schema("Files to check out. Folders and globs are expanded.")}), &["paths"]),
            read_only: false,
            destructive: false,
        },
        Tool {
            name: "ambar_submit",
            description: "Submit local changes to the server as one change, releasing their locks. Only when the user asked for it.",
            schema: obj(
                json!({
                    "message": {"type": "string", "description": "What changed and why."},
                    "paths": paths_schema("Only these files (default: every change)."),
                    "keep_locks": {"type": "boolean", "description": "Keep the files checked out."},
                    "confirm_mass_delete": {"type": "boolean", "description": "Needed only when the submit deletes more than 50 files and 20% of the project. Set it only after the user has explicitly agreed to those deletions in this conversation."}
                }),
                &["message"],
            ),
            read_only: false,
            destructive: false,
        },
        Tool {
            name: "ambar_sync",
            description: "Get the latest changes from the server. Text files are merged; overlapping edits become conflicts.",
            schema: obj(
                json!({"paths": paths_schema("Only these files or folders."), "to": {"type": "integer", "description": "Go to this change instead of the latest."}}),
                &[],
            ),
            read_only: false,
            destructive: false,
        },
        Tool {
            name: "ambar_revert",
            description: "Throw away local changes to files (they go to the Ambar trash) and release their locks.",
            schema: obj(json!({"paths": paths_schema("Files to revert.")}), &["paths"]),
            read_only: false,
            destructive: true,
        },
        Tool {
            name: "ambar_resolve",
            description: "Resolve sync conflicts: `mine` keeps your version, `theirs` takes the server's (yours goes to trash), `merged` accepts the file as you edited it (no conflict markers left).",
            schema: obj(
                json!({"paths": paths_schema("Conflicted files."), "using": {"type": "string", "enum": ["mine", "theirs", "merged"]}}),
                &["paths", "using"],
            ),
            read_only: false,
            destructive: true,
        },
        Tool {
            name: "ambar_diff",
            description: "Unified diff of local changes, or of a submitted change with `change`. Binary files are summarised.",
            schema: obj(
                json!({"paths": paths_schema("Limit to these files."), "change": {"type": "integer", "description": "Show this submitted change instead of local edits."}}),
                &[],
            ),
            read_only: true,
            destructive: false,
        },
        Tool {
            name: "ambar_history",
            description: "List recent changes (optionally of one file), or details of one change with `change`.",
            schema: obj(
                json!({
                    "path": {"type": "string", "description": "History of this file."},
                    "change": {"type": "integer", "description": "Show the files of this change."},
                    "limit": {"type": "integer", "description": "How many changes (default 30, max 100)."}
                }),
                &[],
            ),
            read_only: true,
            destructive: false,
        },
        Tool {
            name: "ambar_locks",
            description: "All locks in the project: who has which file checked out.",
            schema: obj(json!({}), &[]),
            read_only: true,
            destructive: false,
        },
        Tool {
            name: "ambar_shelf",
            description: "Park work on the server without submitting it. action: save (needs message), list, apply (id; brings the files back here). Deleting a shelf is left to the user.",
            schema: obj(
                json!({
                    "action": {"type": "string", "enum": ["save", "list", "apply"]},
                    "message": {"type": "string"},
                    "paths": paths_schema("Files to shelve (default: every change)."),
                    "id": {"type": "integer"}
                }),
                &["action"],
            ),
            read_only: false,
            destructive: false,
        },
        Tool {
            name: "ambar_restore",
            description: "The Ambar trash: without `id` lists entries of overwritten or reverted work; with `id` restores them (optionally only `paths`).",
            schema: obj(json!({"id": {"type": "string"}, "paths": paths_schema("Only these files of the entry.")}), &[]),
            read_only: false,
            destructive: false,
        },
        Tool {
            name: "ambar_rollback",
            description: "Write the project (or paths) as of an older change into the workspace as ordinary local changes to review and submit. History is not rewritten.",
            schema: obj(json!({"change": {"type": "integer"}, "paths": paths_schema("Only these files.")}), &["change"]),
            read_only: false,
            destructive: true,
        },
    ]
}

/// Refuses arguments the tool's schema does not declare (`dir` is taken off before this).
fn check_args(tool: &str, args: &Map<String, Value>) -> Result<(), AmbarError> {
    let Some(t) = tools().into_iter().find(|t| t.name == tool) else {
        return Err(AmbarError::invalid(format!("Unknown tool {tool}.")));
    };
    let props = t.schema["properties"].as_object().cloned().unwrap_or_default();
    let unknown: Vec<&str> = args.keys().map(String::as_str).filter(|k| !props.contains_key(*k)).collect();
    if !unknown.is_empty() {
        let mut known: Vec<&str> = props.keys().map(String::as_str).collect();
        known.sort_unstable();
        return Err(
            AmbarError::invalid(format!("{tool} does not take {}.", unknown.join(", "))).hint(format!("It takes: {}.", known.join(", ")))
        );
    }
    Ok(())
}

/// Maps a tool call onto an op and its arguments.
fn route(tool: &str, mut args: Map<String, Value>) -> Result<(&'static str, Value), AmbarError> {
    check_args(tool, &args)?;
    let op = match tool {
        "ambar_status" => "status",
        "ambar_files" => {
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(100).min(CAP as u64);
            args.insert("limit".into(), json!(limit));
            "files"
        }
        "ambar_checkout" => "edit",
        "ambar_submit" => "submit",
        "ambar_sync" => "sync",
        "ambar_revert" => "revert",
        "ambar_resolve" => "resolve",
        "ambar_diff" => "diff",
        "ambar_history" => {
            if args.get("change").is_some_and(|c| !c.is_null()) {
                "show"
            } else {
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(30).clamp(1, HISTORY_CAP);
                args.insert("limit".into(), json!(limit));
                "history"
            }
        }
        "ambar_locks" => "locks",
        "ambar_shelf" => match args.remove("action").as_ref().and_then(Value::as_str) {
            Some("save") => "shelve",
            Some("list") => "shelves",
            Some("apply") => "unshelve",
            _ => return Err(AmbarError::invalid("action must be save, list or apply.")),
        },
        "ambar_restore" => {
            if args.get("id").is_some_and(|c| !c.is_null()) {
                "restore"
            } else {
                "trash"
            }
        }
        "ambar_rollback" => "rollback",
        _ => return Err(AmbarError::invalid(format!("Unknown tool {tool}."))),
    };
    Ok((op, Value::Object(args)))
}

/// Caps long lists so a 50,000-file import does not flood the context, and keeps all diff text of
/// one answer under [`TEXT_CAP`] together.
pub fn compact(v: Value) -> Value {
    let mut budget = TEXT_CAP;
    compact_in(v, &mut budget)
}

fn compact_in(v: Value, budget: &mut usize) -> Value {
    match v {
        Value::Array(a) if a.len() > CAP => {
            let omitted = a.len() - CAP;
            json!({"items": a.into_iter().take(CAP).map(|v| compact_in(v, budget)).collect::<Vec<_>>(), "omitted": omitted})
        }
        Value::Array(a) => Value::Array(a.into_iter().map(|v| compact_in(v, budget)).collect()),
        Value::Object(o) => {
            let mut out = Map::new();
            for (k, v) in o {
                match v {
                    Value::Array(a) if a.len() > CAP => {
                        out.insert(format!("{k}_omitted"), json!(a.len() - CAP));
                        out.insert(k, Value::Array(a.into_iter().take(CAP).map(|v| compact_in(v, budget)).collect()));
                    }
                    Value::String(s) if k == "text" || k == "diff" => {
                        let text = if s.len() <= *budget {
                            *budget -= s.len();
                            s
                        } else {
                            let mut cut = *budget;
                            while !s.is_char_boundary(cut) {
                                cut -= 1;
                            }
                            *budget = 0;
                            format!("{}\n… (truncated; ask for fewer paths)", &s[..cut])
                        };
                        out.insert(k, json!(text));
                    }
                    v => {
                        out.insert(k, compact_in(v, budget));
                    }
                }
            }
            Value::Object(out)
        }
        v => v,
    }
}

/// Only what an agent needs per file: path, state, and who holds the lock.
fn slim_files(v: Value) -> Value {
    let files: Vec<Value> = v["files"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| {
            let mut o = json!({"path": f["path"], "state": f["state"]});
            if f["lockable"] == true {
                o["lockable"] = json!(true);
            }
            if let Some(l) = f["lock"].as_object() {
                o["locked_by"] = if l.get("mine") == Some(&json!(true)) { json!("you") } else { l["user"].clone() };
                if l.get("agent").is_some_and(|a| !a.is_null()) {
                    o["agent"] = l["agent"].clone();
                }
            }
            o
        })
        .collect();
    json!({"total": v["total"], "files": files})
}

/// Drops what costs an agent context and tells it nothing: the project's lock patterns (repeated in
/// every status) and fields that are null, false or empty.
pub fn prune(v: Value) -> Value {
    match v {
        Value::Object(o) => Value::Object(
            o.into_iter()
                .filter(|(k, _)| k != "lock_patterns")
                .map(|(k, v)| (k, prune(v)))
                .filter(|(_, v)| match v {
                    Value::Null | Value::Bool(false) => false,
                    Value::String(s) => !s.is_empty(),
                    Value::Array(a) => !a.is_empty(),
                    Value::Object(o) => !o.is_empty(),
                    _ => true,
                })
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.into_iter().map(prune).collect()),
        v => v,
    }
}

pub struct Session {
    base: OpCtx,
    agent_fixed: bool,
}

impl Session {
    pub fn new(dir: PathBuf, agent: Option<String>) -> Self {
        let agent_fixed = agent.is_some();
        Self { base: OpCtx::new(dir, agent), agent_fixed }
    }

    /// Handles one message; returns the reply, if any.
    pub fn handle(&mut self, msg: &Value) -> Option<Value> {
        let id = msg.get("id").cloned();
        let method = msg["method"].as_str().unwrap_or_default();
        let Some(id) = id else {
            return None; // notifications (initialized, cancelled…) need no answer
        };
        // A message without a method is a response to something we never send.
        msg.get("method")?;
        let result = match method {
            "initialize" => Ok(self.initialize(&msg["params"])),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tools().iter().map(|t| json!({
                "name": t.name,
                "description": t.description,
                "inputSchema": t.schema,
                "annotations": {
                    "readOnlyHint": t.read_only,
                    "destructiveHint": t.destructive,
                    "idempotentHint": t.read_only,
                    "openWorldHint": false,
                },
            })).collect::<Vec<_>>()})),
            "tools/call" => Ok(self.call(&msg["params"])),
            "resources/list" => Ok(json!({"resources": []})),
            "prompts/list" => Ok(json!({"prompts": []})),
            _ => Err(json!({"code": -32601, "message": format!("Method not found: {method}")})),
        };
        Some(match result {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
        })
    }

    fn initialize(&mut self, params: &Value) -> Value {
        let asked = params["protocolVersion"].as_str().unwrap_or_default();
        let version = VERSIONS.iter().find(|v| **v == asked).copied().unwrap_or(VERSIONS[0]);
        if !self.agent_fixed
            && let Some(name) = params["clientInfo"]["name"].as_str().filter(|n| !n.trim().is_empty())
        {
            self.base.agent = Some(name.trim().to_string());
        }
        json!({
            "protocolVersion": version,
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": "ambar", "title": "Ambar version control", "version": env!("CARGO_PKG_VERSION")},
            "instructions": INSTRUCTIONS,
        })
    }

    fn call(&self, params: &Value) -> Value {
        let name = params["name"].as_str().unwrap_or_default();
        let args = params["arguments"].as_object().cloned().unwrap_or_default();
        let r = (|| {
            let mut args = args;
            let mut ctx = self.base.clone();
            if let Some(dir) = args.remove("dir").and_then(|d| d.as_str().map(PathBuf::from)) {
                ctx.dir = if dir.is_absolute() { dir } else { ctx.dir.join(dir) };
            }
            let (op, args) = route(name, args)?;
            ops::dispatch(op, args, &ctx)
        })();
        let r = if name == "ambar_files" { r.map(slim_files) } else { r };
        let is_error = r.is_err();
        let mut body = prune(compact(ops::envelope(&r)));
        body["ok"] = json!(!is_error);
        json!({
            "content": [{"type": "text", "text": serde_json::to_string(&body).unwrap_or_default()}],
            "isError": is_error,
        })
    }
}

pub fn serve(dir: PathBuf, agent: Option<String>) -> std::io::Result<()> {
    let mut session = Session::new(dir, agent);
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(Value::Array(batch)) => {
                let replies: Vec<Value> = batch.iter().filter_map(|m| session.handle(m)).collect();
                (!replies.is_empty()).then_some(Value::Array(replies))
            }
            Ok(msg) => session.handle(&msg),
            Err(e) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("Parse error: {e}")}})),
        };
        if let Some(r) = reply {
            serde_json::to_writer(&mut stdout, &r)?;
            stdout.write_all(b"\n")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Session {
        Session::new(std::env::temp_dir(), None)
    }

    #[test]
    fn negotiates_version_and_agent() {
        let mut s = session();
        let r = s
            .handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","clientInfo":{"name":"claude-code","version":"1"}}}))
            .unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(s.base.agent.as_deref(), Some("claude-code"));
        let r = s.handle(&json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"1999-01-01"}})).unwrap();
        assert_eq!(r["result"]["protocolVersion"], VERSIONS[0]);
        assert!(s.handle(&json!({"jsonrpc":"2.0","method":"notifications/initialized"})).is_none());
        let r = s.handle(&json!({"jsonrpc":"2.0","id":3,"method":"nope"})).unwrap();
        assert_eq!(r["error"]["code"], -32601);
    }

    #[test]
    fn tools_are_described_and_safe() {
        let names: Vec<_> = tools().iter().map(|t| t.name).collect();
        assert!(!names.iter().any(|n| n.contains("unlock") || n.contains("revoke") || n.contains("rules")));
        for t in tools() {
            assert_eq!(t.schema["type"], "object");
            assert!(t.schema["properties"]["dir"].is_object());
        }
        let args = |v: Value| v.as_object().cloned().unwrap();
        let (op, a) = route("ambar_shelf", args(json!({"action":"apply","id":3}))).unwrap();
        assert_eq!(op, "unshelve");
        assert!(a.get("action").is_none());
        assert_eq!(route("ambar_history", Map::new()).unwrap().1["limit"], 30);
        assert_eq!(route("ambar_history", args(json!({"limit": 100000}))).unwrap().1["limit"], HISTORY_CAP);
        assert_eq!(route("ambar_history", args(json!({"limit": null}))).unwrap().1["limit"], 30);
        assert_eq!(route("ambar_restore", Map::new()).unwrap().0, "trash");
        // Only declared arguments: no forcing, no offline checkouts, no shelf deletion.
        for (tool, bad) in [
            ("ambar_shelf", json!({"action":"apply","id":3,"force":true})),
            ("ambar_checkout", json!({"paths":["a"],"offline":true})),
            ("ambar_status", json!({"offline":true})),
            ("ambar_revert", json!({"paths":["a"],"force":true})),
            ("ambar_submit", json!({"message":"m","force":true})),
        ] {
            assert_eq!(route(tool, args(bad)).unwrap_err().code, ambar_core::Code::Invalid, "{tool}");
        }
        assert!(route("ambar_shelf", args(json!({"action":"delete","id":3}))).is_err());
        assert!(route("ambar_submit", args(json!({"message":"m","confirm_mass_delete":true}))).is_ok());
        // Every tool argument is declared; confirm_mass_delete says the user must have agreed.
        let submit = tools().into_iter().find(|t| t.name == "ambar_submit").unwrap();
        assert!(submit.schema["properties"]["confirm_mass_delete"]["description"].as_str().unwrap().contains("user has explicitly agreed"));
        for t in tools() {
            assert_eq!(t.schema["additionalProperties"], false);
            assert!(t.schema["properties"].get("force").is_none() && t.schema["properties"].get("offline").is_none(), "{}", t.name);
        }
    }

    /// Accounts are for people: no tool signs in, changes a password or a role, or invites anybody.
    #[test]
    fn accounts_are_out_of_reach() {
        let hidden = [
            "join",
            "login",
            "logout",
            "account",
            "set_password",
            "sessions",
            "session_end",
            "set_role",
            "server_link",
            "invite",
            "users",
            "revoke",
        ];
        for op in hidden {
            assert!(crate::ops::OPS.contains(&op), "{op}");
            assert!(route(&format!("ambar_{op}"), Map::new()).is_err(), "{op}");
        }
        for t in tools() {
            assert!(!t.schema.to_string().contains("password"), "{}", t.name);
            let name = t.name.trim_start_matches("ambar_");
            assert!(!hidden.contains(&name), "{name}");
        }
    }

    #[test]
    fn errors_are_tool_results() {
        let s = session();
        let r = s.call(&json!({"name":"ambar_shelf","arguments":{"action":"explode"}}));
        assert_eq!(r["isError"], true);
        let body: Value = serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["error"]["code"], "invalid");
    }

    #[test]
    fn prunes_noise() {
        let v = prune(
            json!({"workspace": {"project": {"name": "G", "lock_patterns": ["*.png"]}}, "notes": [], "agent": null, "x": false, "head": 0}),
        );
        assert_eq!(v, json!({"workspace": {"project": {"name": "G"}}, "head": 0}));
    }

    #[test]
    fn caps_lists() {
        let v = compact(json!({"changes": (0..250).collect::<Vec<_>>(), "n": 1}));
        assert_eq!(v["changes"].as_array().unwrap().len(), CAP);
        assert_eq!(v["changes_omitted"], 50);
        let v = compact(json!((0..201).collect::<Vec<_>>()));
        assert_eq!(v["omitted"], 1);
        // The text limit holds for the whole answer, not per file.
        let big = "x".repeat(TEXT_CAP / 2 + 10);
        let v = compact(json!({"files": [{"text": big}, {"text": big}, {"text": big}]}));
        let total: usize = v["files"].as_array().unwrap().iter().map(|f| f["text"].as_str().unwrap().len()).sum();
        assert!(total < TEXT_CAP + 200, "{total}");
    }
}
