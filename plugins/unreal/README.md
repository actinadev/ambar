# Ambar for Unreal Engine

A revision control provider for the Unreal Editor (UE 5.4 or newer). It shows Ambar's state on every
asset in the Content Browser, checks binary assets out (locks them) when you start editing, and lets
you sync, submit, revert, view history and diff old revisions without leaving the editor.

The plugin is a thin layer over the `ambar` command line tool: it runs `ambar --json …` in the
background and never talks to the server itself. Whatever works in a terminal works in the editor.

## Install

You need Ambar itself first, and a workspace: the project folder (or a folder above it) must have been
created with `ambar clone` or `ambar create`, or through the Ambar window.

### C++ projects, or if you have Visual Studio

In the project folder run:

```
ambar plugin install
```

This copies the plugin into `Plugins/AmbarSourceControl`. Start the editor; it asks to build the
missing module, say yes. (Building needs Visual Studio with the "Game development with C++" workload,
like any C++ plugin. Unreal's build also insists on a .NET Framework SDK: if the build fails with
"Could not find NetFxSDK install dir", add the ".NET Framework 4.8 SDK" component in the Visual Studio
Installer.)

### Blueprint-only projects without Visual Studio

Unreal cannot compile a plugin for a project that has no compiler. Download the prebuilt
`AmbarSourceControl-UE<version>-Win64.zip` for your engine version from the Ambar releases page and
unzip it into `<YourProject>/Plugins/`, so that you get
`<YourProject>/Plugins/AmbarSourceControl/AmbarSourceControl.uplugin` next to a `Binaries` folder.

Then add this line to the project's `.ambarignore`, so that the plugin's program file reaches your team too:

```
!Plugins/AmbarSourceControl/Binaries/
```

A prebuilt plugin only loads in the engine version it was built for (5.4, 5.5, …): pick the matching zip.

## Enable

1. Edit > Plugins, search for "Ambar", make sure **Ambar Revision Control** is enabled (it is by
   default once installed), restart if asked.
2. Click **Revision Control** in the bottom-right corner of the editor (or the status-bar button) >
   **Connect to Revision Control**.
3. Choose **Ambar** as the provider. The dialog shows the workspace, project, server and user that
   Ambar found, and whether the server is reachable.
4. Click **Accept Settings**.

The plugin finds `ambar` on your `PATH`, then in `~/.ambar/bin` (`%USERPROFILE%\.ambar\bin` on Windows).
If it is somewhere else, type its full path into **Ambar executable** in the same dialog.
**Open Ambar** opens the Ambar window (`ambar ui`) for history, locks, invites and server setup.

## Recommended editor settings

Edit > Editor Preferences > General > Loading & Saving > Source Control:

- **Automatically Checkout on Asset Modification**: on. The first
  change to an asset locks it for you, so two people never edit the same `.uasset`.
- **Prompt for Checkout on Asset Modification**: on, if you prefer to
  be asked instead.
- **Add New Files when Modified**: either way. Ambar adds new files
  by itself; the plugin answers "Mark for Add" with success.

## How Ambar maps to Unreal's terms

| Unreal | Ambar |
|---|---|
| Check Out | `ambar edit`: takes the lock (binary files) and makes the file writable. Text files never need it. |
| Checked out by someone else | Someone else's lock, with their name, their computer and, for AI agents, "via AI agent *name*". |
| Mark for Add | Nothing to do: new files are added automatically. |
| Check In / Submit | `ambar submit -m "…"`. The success message names the change number. |
| Revert | `ambar revert`. Replaced content goes to Ambar's trash; `ambar restore` brings it back. |
| Sync | `ambar sync`. |
| History, Diff against depot | `ambar history`; old revisions are exported with `ambar export` so the asset diff tool can open them. |
| Resolve | `ambar resolve --using mine`. |
| Changelists | Not used: a submit takes the files you pick. |

Files outside the workspace show as "Unknown" and are left alone.

While the editor has focus the plugin runs a quick `ambar status` at most every 30 seconds; when
someone submits or takes or releases a lock, the icons update. Set
`RefreshIntervalSeconds` in the `[AmbarSourceControl.AmbarSourceControlSettings]` section of
`Saved/Config/<Platform>Editor/SourceControlSettings.ini` to change the interval (0 turns it off).

## Command line and automation

The provider works in commandlets and with `-unattended` (no dialogs are shown; operations run inline).
For example `-SCCProvider=Ambar` on an editor command line selects it.

The plugin's tests run with:

```
UnrealEditor-Cmd.exe <Project>.uproject -ExecCmds="Automation RunTests Ambar; Quit" -unattended -nullrhi -nosplash -log
```

`Ambar.Cli.*` always runs. `Ambar.Provider.EndToEnd` submits, locks and deletes real files under
`Content/AmbarTest` of the project, so it only runs when `AMBAR_UE_TEST=1` is set; with
`AMBAR_UE_TEST_WS2=<folder of a second workspace>` it also checks a lock held elsewhere.

## Building the plugin from source

```
RunUAT.bat BuildPlugin -Plugin=<path>\AmbarSourceControl\AmbarSourceControl.uplugin -Package=<output folder> -TargetPlatforms=Win64 -Rocket
```

The source is MIT licensed, like the rest of Ambar.
