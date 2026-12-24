# Ambar for Godot

Godot side of Ambar: version control for small game teams with enforced locks on binary files. The addon
runs the `ambar` program with `--json`; it has no other dependency. Godot 4.2 or newer.

## Install

From the project folder (or anywhere inside the workspace):

```
ambar plugin install
```

That copies this folder to `addons/ambar`. Or copy it there yourself. Then enable it in
**Project > Project Settings > Plugins**. The **Ambar** dock appears on the right.

The Godot project may sit anywhere inside the Ambar workspace (for example `Game/godot` with the workspace
root at `Game/`). If it is not in a workspace yet, the dock says so; **Open Ambar** starts the app, where
you can create a project from the folder or get one from a server.

## Finding `ambar`

1. **Editor Settings > Ambar > Executable Path**, if set (a file or the folder containing it);
2. `ambar` / `ambar.exe` on `PATH`;
3. `$AMBAR_HOME/bin`, then `~/.ambar/bin`.

## What it does

Lockable files (by default `*.scn`, `*.res` and common binaries such as textures, models and audio; the
server's rules decide) are read-only until they are checked out. `.tscn`/`.tres` are text and merge, so
they are never locked.

| Where | What |
|---|---|
| Toolbar banner | When the scene being edited, or the resource in the Inspector, is lockable and read-only, the banner says so, with a **Check out** button. When someone else holds the lock it names them, *including AI agents*. |
| Saving | Godot calls the plugin before saving (`_apply_changes`). If the scene or resource has unsaved edits and its file is read-only, it is checked out right then and the editor waits for the answer (Editor Settings > Ambar > Checkout Timeout Seconds, 20 s by default). If the lock is refused, the reason is shown and Godot's save of that file fails; your edits stay in the editor. |
| Dock | **Changes** with check boxes (right-click: Revert, Check out, Release lock, History, Show in FileSystem; double-click shows the file), message, **Submit**; **Get latest**; **Conflicts** (Keep mine / Take theirs / Mark merged); files **checked out by you** (Release); **locks of others**; **Open Ambar** (the full app: history, shelves, trash, users, invites); **Check out selected files** (what is selected in the FileSystem dock, or the open scene). |
| FileSystem dock context menu | Godot 4.4+: *Ambar: Check out / Revert… / Release lock / History*. On older versions use the dock button. |

Details that matter:

- **Sidecars travel with their asset.** `foo.png.import` and `foo.gd.uid` are submitted and reverted with
  `foo.png` / `foo.gd` when they changed too, and ticking one ticks the other.
- **Before submit and get latest** all scenes are saved.
- **After get latest, revert and resolve** the FileSystem is rescanned and open scenes whose file changed
  are reloaded (unless they hold edits that could not be saved).
- **Nothing blocks the editor on the network** except the checkout before a save. `ambar` runs on worker
  threads; the state is refreshed at most every 15 s while the editor has focus, when it gets focus, after
  file system changes and after each operation.
- **Headless editor** (`--headless`, CI): the addon stays passive.
- Reverted or overwritten work goes to `.ambar/trash` and can be restored with `ambar restore`.

## Licence

MIT, see [LICENSE](LICENSE).
