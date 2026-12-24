# Contributing

`docs/DESIGN.md` is the contract. Read the section you are about to change, and change it in the same commit.

```
cargo test -p ambar-core -p ambar-server -p ambar-client -p ambar
cargo clippy --workspace --all-targets -- -D warnings
```

On a Mac, `sh scripts/build-macos.sh` runs the tests and builds the Mac downloads.

Ground rules:

- Losing someone's work is the worst bug this project can have. A change that writes to or deletes from a workspace needs
  a test in which it is interrupted, and one in which the file changed at the wrong moment.
- A new feature goes into `ops.rs`, so that the CLI, the GUI and AI agents all get it.
- Errors say what happened and what to do next. The hint names a command.
- Changing chunk parameters, ids or `model.rs` fields breaks existing repositories. The golden tests are there to stop you.
- Do not copy code from Unreal Engine's own plugins: they are under Epic's EULA, and this project is MIT.
