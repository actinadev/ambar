# Ambar for Unity

Unity side of Ambar: version control for small game teams with enforced locks on
binary assets. The package runs the `ambar` program with `--json`; it has no other dependency.

Unity 2022.3 or newer (tested API surface: 2022.3 LTS and Unity 6 / 6000.x). Editor only: nothing is
added to builds.

## Install

From the project folder (or anywhere inside the workspace):

```
ambar plugin install
```

That copies this package to `Packages/com.ambar.versioncontrol`. Or copy the folder there yourself, or use
*Package Manager > + > Add package from disk…* and pick `package.json`.

Then open **Window > Ambar**.

The Unity project may sit anywhere inside the Ambar workspace (for example `Game/UnityProject` with the
workspace root at `Game/`). If the project is not in a workspace yet, the window offers **Open Ambar**,
where you can create a project from the folder or get one from a server.

## Finding `ambar`

1. **Preferences > Ambar > ambar executable**, if set (a file or the folder containing it);
2. `ambar` / `ambar.exe` on `PATH`;
3. `$AMBAR_HOME/bin`, then `~/.ambar/bin`.

## What it does

| Where | What |
|---|---|
| Editing | A lockable file (`.unity`, `.prefab`, textures, models, audio … as set on the server) is read-only until it is checked out. Unity asks *is this open for edit?*; the answer comes from the read-only bit and the cached lock list, so it costs nothing. The Inspector shows a **Check out** button and who holds the lock, *including AI agents*. |
| Check out | Unity's own *Check out* (Inspector, `AssetDatabase.MakeEditable`) runs `ambar edit` and waits for it, with a cancellable progress bar and a short timeout (Preferences > Ambar, 20 s by default). The `.meta` is checked out too when it is read-only. If the server cannot be reached you are asked whether to make the file writable without a lock. |
| Save | Before Unity writes read-only files they are checked out. Files that still cannot be written (someone else has the lock) are **not saved**, and a dialog names them and the lock holder. Your edits stay in the editor. |
| Move / rename / delete | The file (or every read-only file in the folder) is checked out first. If someone else holds a lock there, the operation is refused with their name. Unity then moves or deletes the files itself. |
| Project window | A small badge per asset: **E** checked out by you, **L** locked by someone else, **M** modified, **+** added, **O** a newer revision is on the server, **!** conflict. Hover for details. |
| Window > Ambar | Changes with check boxes, message, **Submit**; **Get latest**; files you have checked out (Release); locks of others; conflicts (Keep mine / Take theirs / Mark merged); what is new on the server; **Open Ambar** (the full app: history, shelves, trash, users, invites). |
| Assets > Ambar (also right-click) | Check Out, Revert…, Release Lock, History, Get Latest. |

Details that matter:

- **Assets and `.meta` travel together.** Submit and revert add the partner of every selected file when it
  is changed too; un-ticking one un-ticks the other.
- **Before submit** the open scenes and assets are saved.
- **Get latest** asks to save modified scenes, turns off Unity's auto refresh while files change, imports
  once at the end, and reloads open scenes that changed on disk.
- **Nothing blocks the editor on the network** except the checkout Unity waits for. The state is refreshed by
  `ambar status` on a worker thread at most every 15 s while Unity has focus, when it gets focus, and right
  after an operation.
- **Batch mode** (`-batchmode`, CI builds): the package stays completely passive.
- Reverted or overwritten work goes to `.ambar/trash` and can be restored with `ambar restore`.

## Tests

`Tests/Editor` has EditMode tests. Add the package to `testables` in `Packages/manifest.json`:

```json
"testables": ["com.ambar.versioncontrol"]
```

The end-to-end test starts a private server with two temporary users and needs `AMBAR_TEST_EXE` set to an
`ambar` executable; without it the test is ignored. It never touches your real `~/.ambar`.

## Licence

MIT, see [LICENSE.md](LICENSE.md).
