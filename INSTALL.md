# Installing Ambar: a guide for AI agents

You are an AI agent and somebody asked you to install Ambar. Follow this page from top to bottom. It is also
fine for people who like terminals; everybody else is better off with the [README](README.md).

**What you are installing.** Ambar is version control for game projects: one program that is the desktop app, the
command line, the server and an MCP server. One computer of the team keeps the files (the *host*), the others
connect to it. It installs for the current user only and needs no administrator rights.

## Rules

1. **Never ask for, choose, read or type a password.** The user types it into the Ambar window. Never put one in a
   command, a file or the chat.
2. **Do not start the app in the foreground.** `ambar` without arguments, `ambar ui` and `ambar host` keep running, and
   your shell would wait forever. Use the commands in step 3.
3. **Do not open the user's computer to a network on your own.** No firewall rules, no port forwarding, no
   `--lan` or `--public` unless the user asks for it. Tailscale is recommended; installing it and signing in
   to it needs the user's yes.
4. **An invite link is a key.** Show it to the user, who sends it on. Do not post it anywhere.
5. Add `--json` to commands. You get one line, `{"ok":true,"data":…}` or `{"ok":false,"error":{"code","message","hint"}}`.
   The `hint` says what to do next.

## Step 0: what does the user want?

If the request does not say, ask this one question:

> Are you starting a project for your team on this computer, did somebody send you an invite link, or do you already
> have an account on a server?

| Answer | Do |
|---|---|
| Starting a project | Steps 1, 2, 3, **4A**, 5, 6 |
| "I have a link", `ambar://join/…` | Steps 1, 2, 3, **4B**, 5, 6 |
| "I have an account", or a link with `ambar://server/…` | Steps 1, 2, 3, **4B**, 5, 6 |
| "Just install it" | Steps 1, 2, 3 |

For *starting a project* you also need the game's folder: the one with the `.uproject` file, the Unity folder that
contains `Assets`, or the one with `project.godot`. If you are already working in it, use it.

Also find out **where the friends are**: in the same house or office, or somewhere else? Somewhere else means Tailscale, and it
is easiest to have it running before step 3.

## Step 1: install

First see whether it is there already:

```powershell
# Windows (PowerShell)
& "$HOME\.ambar\bin\ambar.exe" --version
```

```sh
# macOS, Linux
~/.ambar/bin/ambar --version
```

If that prints a version and the user did not ask for an update, go to step 2. Before an update, ask the user to quit
Ambar: right-click its icon next to the clock, then *Quit*. If this computer is the team's server, the team is
disconnected meanwhile. From version 0.2.0 on, `ambar --json update` installs the latest version; open Ambar again afterwards.
For 0.1.0, use the lines below.

**Windows 10 / 11, 64-bit** (PowerShell)

```powershell
irm https://raw.githubusercontent.com/actinadev/ambar/main/scripts/install.ps1 | iex
```

**Linux** (macOS has no ready-made download yet: build it, see below)

```sh
curl -fsSL https://raw.githubusercontent.com/actinadev/ambar/main/scripts/install.sh | sh
```

Both scripts download the latest release, compare its SHA-256 checksum, and put the program in `~/.ambar/bin`. On
Windows the user's PATH, the Start menu and `ambar://` links are set up too. If you prefer not to pipe a script into a
shell, read it first ([install.ps1](scripts/install.ps1), [install.sh](scripts/install.sh)), or do the same by hand:

```powershell
$base = 'https://github.com/actinadev/ambar/releases/latest/download/ambar-x86_64-pc-windows-msvc.zip'
$dir = Join-Path $env:TEMP 'ambar-install'; New-Item -ItemType Directory -Force $dir | Out-Null
Invoke-WebRequest $base -OutFile "$dir\ambar.zip" -UseBasicParsing
Invoke-WebRequest "$base.sha256" -OutFile "$dir\sum.txt" -UseBasicParsing
if ((Get-FileHash "$dir\ambar.zip").Hash -ne ((Get-Content "$dir\sum.txt" -Raw) -split '\s+')[0]) { throw 'Checksum mismatch, do not run it' }
Expand-Archive "$dir\ambar.zip" $dir -Force
& "$dir\ambar.exe" --json setup
```

**No release for this system, or the download fails with 404?** Build it. This needs git, and Rust 1.99 or newer; ask
before installing Rust. On Linux and macOS, put the result into `~/.ambar/bin` yourself.

```sh
git clone https://github.com/actinadev/ambar && cd ambar
cargo build --release --locked -p ambar      # result: target/release/ambar(.exe)
```

```powershell
.\target\release\ambar.exe --json setup      # Windows: installs the program you just built
```

## Step 2: check

Your shell was started before the installation, so it may not know `ambar` yet. **Use the full path in this
session**; new terminals find `ambar` by themselves on Windows. On macOS and Linux, tell the user the PATH line that
the script printed.

```powershell
$ambar = "$HOME\.ambar\bin\ambar.exe"        # macOS, Linux: ambar=~/.ambar/bin/ambar
& $ambar --version
& $ambar --json doctor
```

On a fresh computer `doctor` has up to three warnings, and none of them stops you:

- *No server joined yet*: that is step 3.
- *Windows long path support is off*: it only matters for projects with very deep folders. The fix needs an administrator, so
  mention it and leave it to the user.
- *Tailscale is not installed*: fine when everybody is in the same house or office.

If the friends are somewhere else, tell the user about
[Tailscale](https://tailscale.com/download) now: every member installs it, and the host shares this computer with
each friend once, in Tailscale's own admin page. Ambar finds Tailscale by itself when it is running and signed in. The
steps are in [docs/TAILSCALE.md](docs/TAILSCALE.md); signing in and sharing are the user's part.

## Step 3: open the app

```powershell
Start-Process "$HOME\.ambar\bin\ambar.exe"                                     # Windows
Start-Process "$HOME\.ambar\bin\ambar.exe" -ArgumentList '"ambar://join/…"'    # Windows, with the user's link
```

```sh
nohup ~/.ambar/bin/ambar >/dev/null 2>&1 &                     # macOS, Linux (Linux opens the browser)
nohup ~/.ambar/bin/ambar 'ambar://join/…' >/dev/null 2>&1 &    # with the user's link
```

Then tell the user what to do in the window, and wait for them:

- **Starting a project:** "Choose *Host a project*. Give the team a name, choose your user name and a password. For friends
  elsewhere leave *Tailscale* selected; for the same house or office choose *Same home or office network*. Press *Create
  the server*. If Windows asks whether Ambar may accept connections, allow it. Tell me when it is done; I can do the rest, or you
  continue in the window."
- **With an invite:** "The window shows your invite. Choose a password, press *Join*, and tell me when it is done."
- **With an account:** "Choose *I have an account* and sign in with your user name and password."

No screen (a server over SSH)? Ask the user to run `ambar host` in their own terminal, where it asks for the password.

The connection can be changed later on the *Server* page; send new invites after that, because old ones hold the old
address.

You cannot see the window yourself, so ask the user whether it opened. If it did not, they open **Ambar** from the Start
menu. When they say they are done, check it:

```powershell
& $ambar --json account      # "ok":true, with the server's name and the user's name
```

`not_found` means they are not finished yet. Do not work around it, ask.

## Step 4A: put the project on the server

In the game's folder. If the user went on in the window, the project may exist already: `status` answers `"ok":true`,
and you skip `create`.

```powershell
Set-Location 'C:\path\to\MyGame'
& $ambar --json status           # "not_a_workspace": go on with create
& $ambar --json create           # finds the engine, writes .ambarignore and the lock rules
& $ambar --json ai setup         # .mcp.json and a section in AGENTS.md, so agents use Ambar correctly
```

**The engine plugin.** Use the first row that fits:

| Project | Do |
|---|---|
| Unity, Godot | `& $ambar --json plugin install`. The answer's `next` says what to click in the engine |
| Unreal, Visual Studio is installed | The same. The editor offers to build the plugin at its next start |
| Unreal 5.8, no Visual Studio | The prebuilt plugin, below |
| Another Unreal version, no Visual Studio | No plugin. Locks and submits work from the app and from here |

The Unreal version is `EngineAssociation` in the `.uproject` file. The prebuilt plugin for 5.8, in the project's folder:

```powershell
$url = 'https://github.com/actinadev/ambar/releases/latest/download/AmbarSourceControl-UE5.8-Win64.zip'
$zip = Join-Path $env:TEMP 'ambar-unreal.zip'
Invoke-WebRequest $url -OutFile $zip -UseBasicParsing
Invoke-WebRequest "$url.sha256" -OutFile "$zip.sum" -UseBasicParsing
if ((Get-FileHash $zip).Hash -ne ((Get-Content "$zip.sum" -Raw) -split '\s+')[0]) { throw 'Checksum mismatch, do not use it' }
Expand-Archive $zip .\Plugins -Force      # gives Plugins\AmbarSourceControl\AmbarSourceControl.uplugin
Add-Content .\.ambarignore "`n!Plugins/AmbarSourceControl/Binaries/" -Encoding ascii
```

The last line matters: `Binaries` folders are not shared normally, and without this one your friends would get the plugin without its
program file. If the `.uproject` is in a subfolder of the Ambar project, put that folder in front: `!MyProject/Plugins/…`.

Then in the editor: *Revision Control* (bottom right) > *Connect to Revision Control* > *Ambar* > *Accept Settings*.

**The first submit.** It goes to everybody on the team and stays in the history, so look first:

```powershell
& $ambar --json status           # read every path in "changes"
```

The `.ambarignore` that `create` wrote leaves out what the engine rebuilds and common secrets such as `.env`. It cannot know
everything: look for other keys, passwords in config files and personal notes, add them to `.ambarignore` (it works like
`.gitignore`), and tell the user what you left out. A `.git` folder is never included. Then:

```powershell
& $ambar --json submit -m "First import"
```

Invite the team, one link per person:

```powershell
& $ambar --json invite ayse      # "link" is for that person only; valid for 7 days
```

Look at `addresses` in the answer. With Tailscale it holds a name ending in `.ts.net` or an address starting with `100.`, on a home
network usually one starting with `192.168.` or `10.`. If it is only `127.0.0.1`, or the command fails with `no_address`, friends
cannot reach this computer yet: do not send the link. The user chooses the connection on the *Server* page, and you invite again.

## Step 4B: get the project

```powershell
& $ambar --json projects                             # names and sizes; ask which one if there are several
Set-Location 'D:\Games'                              # ask where; it needs room for the size shown
& $ambar --json clone "Lost Valley"                  # makes the folder "Lost Valley"
Set-Location 'Lost Valley'
& $ambar --json status
```

If the user finished in the window, the project is on the computer already.

## Step 5: final check

```powershell
& $ambar --json doctor           # in the project folder: every "level" is "ok", or you can explain why not
```

## Step 6: tell the user

- What you installed and where (`~/.ambar/bin`), and that they open it as **Ambar** from the Start menu.
- Host: the project's files and history are on this computer. The team can connect while it is on and Ambar runs;
  closing the window leaves it running next to the clock. *Server > Start the server when the computer starts* makes it
  permanent. **A backup on another disk is worth setting up:** *Server > Back up every day*,
  or `ambar --json backup --to DIR --daily`. Ask the user which disk.
- How a day works: *Get latest*, lock the asset you want to change, work, *Submit*.
- What you did not do or could not check.

## When something goes wrong

| `error.code` or symptom | Meaning, and what to do |
|---|---|
| `not_found` from `account` | Nobody has signed in on this computer yet. Step 3 |
| `offline` | The host computer is off, Ambar is not running there, or Tailscale is disconnected on one side |
| `unauthorized` | The session ended: the user signs in again in the app. When joining: the invite was used already or has expired, ask the host for a new one |
| `bad_login` | Wrong name or password. The user tries again; an admin can make a reset link: `ambar invite NAME --reset` |
| `not_a_workspace` | You are not in the project's folder, or the project was not created yet |
| `no_address` | The server only listens on this computer. The user chooses Tailscale or the home network on the *Server* page |
| `locked` | Somebody is working on that file. Tell the user who; never clear the read-only flag yourself |
| `already_hosting` | An Ambar server runs already on this computer. Use it |
| Windows says it "protected your PC" | The program is not signed with a paid certificate. The user decides: *More info > Run anyway* |
| `ambar` is not recognized | Your shell is older than the installation. Use the full path |
| Anything else | Run `ambar --json doctor` and follow the `fix` fields |

## Remove

```powershell
& "$HOME\.ambar\bin\ambar.exe" setup --remove     # Windows: the program, PATH, Start menu, links
```

On macOS and Linux delete `~/.ambar/bin`. Projects, server data and settings stay. **Never delete `~/.ambar/server`**
unless the user explicitly wants the whole history of their team's projects gone.

## After the installation

How agents work in an Ambar project every day is in [docs/AI.md](docs/AI.md).
