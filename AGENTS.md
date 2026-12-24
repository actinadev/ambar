# For AI agents

**Asked to install or set up Ambar?** Follow [INSTALL.md](INSTALL.md) step by step. You do not need to clone or build
this repository. Never ask for the user's password; they type it into the app.

**Asked to use Ambar in a game project?** Read [docs/AI.md](docs/AI.md).

**Working on Ambar's own code?**

- `docs/DESIGN.md` is the contract, `CONTRIBUTING.md` has the ground rules. Read the section you are about to change.
- Crates: `crates/core` (types, chunks), `crates/server`, `crates/client` (workspaces), `crates/ambar` (command line,
  app, MCP; the interface is plain JavaScript in `crates/ambar/gui`). Engine plugins are in `plugins/`.
- Check before you finish: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace`, `node scripts/check-i18n.mjs`.
- Every text in the app exists in English and Turkish.
- Tests must not touch the real `~/.ambar`: set `AMBAR_HOME` to a temporary folder.
