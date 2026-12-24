# Ambar for AI agents

Run `ambar ai setup` in the project. It writes `.mcp.json`, a marked section in `AGENTS.md`, and `CLAUDE.md` if there is
none. Running it again changes nothing. To register the server by hand:

```json
{ "mcpServers": { "ambar": { "command": "ambar", "args": ["mcp"] } } }
```

## The loop

1. `ambar_status`: what is changed, locked and incoming.
2. `ambar_checkout` for binary assets. Text files need nothing.
3. Edit. New and deleted files are noticed by themselves.
4. `ambar_submit` with a message, when the user asks for it.

## From a shell

`--json` prints exactly one envelope on stdout:

```json
{"ok":false,"error":{"code":"locked","message":"…","hint":"…","paths":[{"path":"Content/Hero.uasset","code":"locked","message":"…"}]}}
```

| Exit code | Meaning |
|---|---|
| 0 | Done |
| 1 | Failed; read `error.code` and `error.hint` |
| 2 | Wrong usage |
| 3 | Done, but something needs attention: conflicts, skipped or refused files |

Set `AMBAR_AGENT=name` so that locks and changes are labelled. For many paths use `--paths-from FILE` or `-` for stdin.

Codes worth handling: `locked` (someone is editing it: tell the user, do not force the file writable), `outdated` (sync first), `conflicts`
(resolve first), `file_in_use` (close it in the editor), `offline` (the host PC is off or Tailscale is disconnected),
`mass_delete` (ask the user before confirming).

The full list of operations and their results is in [DESIGN.md §8](DESIGN.md).
