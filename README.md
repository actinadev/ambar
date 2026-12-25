<div align="center">
  <img src="docs/images/logo.png" width="96" alt="">
  <h1>Ambar</h1>
  <p><b>Version control for small game teams</b><br>Your PC is the server. Nobody overwrites anybody. Made for Unreal, Unity, Godot, and AI agents.<br>For Windows and Linux.</p>
  <p>
    <a href="https://github.com/actinadev/ambar/releases/latest"><img src="https://img.shields.io/github/v/release/actinadev/ambar?color=f2a33a&label=download" alt="download"></a>
    <a href="https://github.com/actinadev/ambar/actions/workflows/ci.yml"><img src="https://github.com/actinadev/ambar/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
    <a href="#install"><img src="https://img.shields.io/badge/Windows%20%7C%20Linux-f2a33a" alt="Windows | Linux"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-f2a33a" alt="MIT"></a>
  </p>
  <p><a href="#install">Install</a> · <a href="#set-up-your-team">Set up your team</a> · <a href="#ai-agents">AI agents</a> · <a href="#questions">Questions</a> · <a href="README.tr.md">Türkçe</a></p>
</div>

![The Files page: thumbnails, folders, and who has which file locked](docs/images/files-en.webp)

Making a game with friends means passing around big files that cannot be merged. Two people change the same map, and
one of them loses a day of work. **Ambar keeps one shared copy of the project, remembers every version, and lets only
one person at a time change an asset.** It is free, open source, and runs on your own computer. No cloud, no
subscription.

> [!NOTE]
> Ambar 0.1 is new. It is [tested hard](#how-it-is-tested), but no studio has shipped a game with it yet. Make a backup on another disk:
> *Server > Back up every day*.

## Install

### Let your AI do it

Paste this into Claude Code, Codex, Cursor, or any agent that can run commands on your computer:

```text
Install Ambar on this computer and help me set it up.
Follow https://github.com/actinadev/ambar/blob/main/INSTALL.md step by step.
```

It installs the program, opens the window, and you choose your password there. Then it can put your project on the server for you.

### Or do it yourself

**Windows:** open PowerShell, paste this line, press Enter. Then open **Ambar** from the Start menu.

```powershell
irm https://raw.githubusercontent.com/actinadev/ambar/main/scripts/install.ps1 | iex
```

Or download the zip from the [releases page](https://github.com/actinadev/ambar/releases/latest) and double-click
`ambar.exe` in it. That one file is the whole program.

**Linux** (not tested by hand yet; the app opens in your browser):

```sh
curl -fsSL https://raw.githubusercontent.com/actinadev/ambar/main/scripts/install.sh | sh
```

**macOS** is not supported yet: nobody has tried Ambar on a Mac so far. If you want to be the first, [build it yourself](INSTALL.md#step-1-install).

<details>
<summary><b>For AI agents reading this page</b></summary>

Follow [INSTALL.md](INSTALL.md) ([plain text](https://raw.githubusercontent.com/actinadev/ambar/main/INSTALL.md)). The short version:

1. Ask whether the user starts a project, has an invite link, or has an account.
2. Install with the line above. Use the full path `~/.ambar/bin/ambar` in your current shell.
3. Open the app detached (`Start-Process` on Windows). It does not return while the window is open.
4. The user types the password into the app. Never ask for it.
5. Then, in the game folder: `ambar --json create`, `ai setup`, `plugin install`; read `status` for secrets before
   `submit -m "First import"`. For somebody who joined: `ambar --json clone PROJECT`.
6. Do not open ports, change the firewall, or use `--lan` / `--public` unless asked.

</details>

## Set up your team

One of you is the **host**: the computer that keeps the files. The others join with a link.

![One PC is the server, friends connect to it over an encrypted connection](docs/images/how-en.svg)

### 1. The host creates the server

If your friends are not in the same house, install [Tailscale](https://tailscale.com/download) first. It is a private network, free for small groups, so
you do not touch your router. Your friends install it too, and you share your PC with them once: *⋯ > Share* on
[Tailscale's Machines page](https://login.tailscale.com/admin/machines). The [Tailscale guide](docs/TAILSCALE.md) shows each step.

Then open Ambar, choose **Host a project**, and fill in one form. If Windows asks whether Ambar may accept connections, allow it. Pick the game folder on the next page; Ambar recognizes the engine and leaves out the files that do not
need sharing.

<img src="docs/images/host-en.webp" width="640" alt="Host a project: team name, user name, password, and how friends connect">

### 2. Send each friend a link

On the **Team** page press **Invite**, type a name, and send the link in any chat. A link works for that person only.

<img src="docs/images/invite-en.webp" width="820" alt="Invite dialog: name, role, and how long the link is valid">

### 3. Friends join

They accept your Tailscale share, install Ambar, choose **I have an invite**, paste the link, and choose their own password. Then they pick where
the project goes.

<img src="docs/images/join-en.webp" width="640" alt="I have an invite: the link, a user name and a password">

## A normal day

![Get latest, lock, work, submit](docs/images/day-en.svg)

Code and settings do not need a lock: everybody can edit them, and Ambar merges them. Locks are for files that cannot be
merged, such as maps, models, textures and sounds. Those stay read-only until you lock them, and the server refuses
a change from anybody else.

**Home** tells you what is waiting for you, what is new, and who is working on what.

![Home: things waiting for you, news from the team, who is working on what](docs/images/home-en.webp)

**My changes** shows what you did before you share it: pictures and assets side by side, code line by line.

![My changes: an icon before and after](docs/images/changes-en.webp)

**History** keeps every version. You can look at any of them, and go back.

![History: every change with its files](docs/images/history-en.webp)

And if something goes wrong: whatever Ambar overwrites or reverts goes to its **Trash**, where you can take it back.

## Engine plugins

Lock and submit without leaving the editor. Press *Install* on the Home page, or run `ambar plugin install` in the project.

| Engine | What you get | Tested with |
|---|---|---|
| **Unreal** | Ambar in the editor's own Revision Control menu: lock on edit, submit, history, status icons | UE 5.8. Written for 5.4 and newer |
| **Unity** | Lock on edit, badges in the Project window, submit window | Not in a real Unity editor yet. Reports welcome |
| **Godot** | A dock, lock on save, context menu | Godot 4.8 |

Unreal builds the plugin itself if Visual Studio is installed. If not, there is a prebuilt one for UE 5.8 on the [releases page](https://github.com/actinadev/ambar/releases/latest).
Every other program works without a plugin: Blender, Photoshop, or an engine that is not on this list.

## AI agents

Run `ambar ai setup` in the project (or let the agent do it). Claude Code, Cursor, Codex and others then work with Ambar
like a careful teammate:

- They lock an asset before they change it, and stop when somebody else has it.
- Their locks and changes are marked, so the team sees "Sam (claude-code)".
- What they overwrite or revert is in the Trash.
- Through Ambar's agent tools (MCP) they cannot sign in, manage people, change the lock rules, or break somebody's lock.

Every command also answers in JSON, with an error code and a hint. Details: [docs/AI.md](docs/AI.md).

## The command line

The same program is a full command line.

| | |
|---|---|
| `ambar status` | What changed, what I have locked, what is new |
| `ambar edit Content/Hero.uasset` | Lock it and make it writable |
| `ambar sync` | Get the latest |
| `ambar submit -m "New walk cycle"` | Share, and release my locks |
| `ambar revert PATH` · `ambar restore ID` | Undo; undo the undo |
| `ambar history` · `ambar rollback 41` | Look back; go back, as changes you can review first |
| `ambar shelve -m "WIP"` | Park work on the server without submitting |
| `ambar host` · `ambar invite NAME` | Run the server in a terminal; invite somebody |
| `ambar backup --to D:\Backup --daily` | Back the server up now, and every day from then on |
| `ambar discord connect` | Post every submit to a Discord channel |
| `ambar update` | Install the latest version |
| `ambar doctor` | Find out what is wrong and how to fix it |

## How does it compare?

| | Ambar | Other VCS |
|---|---|---|
| Made for | Small game teams, 2 to 20 people | Studios of any size |
| Setup | One form; your PC is the server | A server to set up and look after |
| Joining a team | An invite link | An account and a workspace to configure |
| Locks | Enforced, ready for Unreal, Unity and Godot files | Enforced once you list the file types |
| Work in progress | Shelves | Shelves and branches |
| MCP server for AI agents | Built in | Separate |
| Price | Free and open source, MIT | Often free only for a few users |

"Other VCS" means the big systems that studios use; they differ from each other. If you need branches, or have hundreds
of people or terabytes, one of them fits better.

## Questions

<details>
<summary><b>Does the host computer have to be on?</b></summary>

For getting the latest, locking and submitting, yes. What you have already locked you can go on editing. Ambar keeps
running next to the clock when you close its window, and can start with the computer (*Server* page).
</details>

<details>
<summary><b>What if the host's disk dies?</b></summary>

The history is gone unless there is a backup; everybody still has their own copy of the current files. *Server > Back up
every day* copies everything to another disk, and after that only what is new, by itself. If the disk is not plugged in, Ambar says so.
</details>

<details>
<summary><b>Is it safe? Who can get in?</b></summary>

Only people you invited, with their name and password. Connections are encrypted, and the app recognizes your server
by its certificate. An admin can remove somebody or sign out a lost laptop on the *Team* page. All members see all projects on the
server. The details, including what Ambar does not protect against, are in [SECURITY.md](SECURITY.md).
</details>

<details>
<summary><b>Windows says "Windows protected your PC". Why?</b></summary>

Windows shows this for programs that are not signed with a paid certificate, and Ambar is not. You can compare the
download with its `.sha256` file, or [build it yourself](#build-it-yourself). To go on: *More info > Run anyway*.
</details>

<details>
<summary><b>Can we do it without Tailscale?</b></summary>

In the same house or office, yes: choose *Same home or office network*. Port forwarding on your router works too, but
then the whole internet can knock on the door, so we do not recommend it.
</details>

<details>
<summary><b>How much disk space does it need?</b></summary>

Big files are split into pieces, and equal pieces are stored once, so a small change to a big file costs little.
Old versions are never deleted, so the host's disk does fill up over time.
</details>

<details>
<summary><b>What can it not do yet?</b></summary>

- No branches, and no permissions per folder.
- Old versions cannot be pruned.
- Symbolic links are not versioned.
</details>

<details>
<summary><b>How do I update it?</b></summary>

Ambar tells you when a new version is out; press *Update*, and it installs it and restarts. Or type `ambar update`. Nothing is
installed without asking you, and you can switch the notice off under *Settings*. Version 0.1.0 cannot do this yet: install
it again as [described above](#install); your projects and the server stay as they are.
</details>

<details>
<summary><b>Can it tell us on Discord?</b></summary>

Yes. On the host's *Server* page, paste the address of a Discord webhook. Every submit then appears in that channel: who,
which project, the message and the files.
</details>

<details>
<summary><b>How do I remove it?</b></summary>

`ambar setup --remove` on Windows. Your projects and the server's data stay where they are.
</details>

## How it is tested

- More than 200 automated tests. One of them lets two users edit, rename, delete, lock, sync, revert and crash at random points, and
  checks after every step that no byte of anybody's work is lost.
- `scripts/stress.py` kills the app and the server in the middle of transfers, then compares every file. On one Windows 11
  PC with everything on the same disk, 5,000 small files plus one 1 GB file (measured with an early build):

  | | Time | Sent |
  |---|---|---|
  | First submit (1.23 GB) | 14 s | everything |
  | Clone | 23 s | everything |
  | `status`, nothing changed | 0.2 s | |
  | Submit a small edit of the 1 GB file | 1.8 s | 0.8 MB |

  Between two computers, your connection is the limit.
- **Not tested by hand yet:** local network and port forwarding modes, macOS and Linux, and the Unity plugin in Unity. If you try
  one, please [tell us how it went](https://github.com/actinadev/ambar/issues).

The pictures on this page show the real app with a made-up project.

## Build it yourself

With [Rust](https://rustup.rs) 1.99 or newer:

```sh
git clone https://github.com/actinadev/ambar && cd ambar
cargo build --release --locked -p ambar      # target/release/ambar
```

## Contributing

Bug reports, ideas and pull requests are welcome, in English or Turkish. Start with [CONTRIBUTING.md](CONTRIBUTING.md); how everything
works is in [docs/DESIGN.md](docs/DESIGN.md). Report security problems [privately](SECURITY.md).

*Ambar* is Turkish for "depot". [MIT license](LICENSE).
