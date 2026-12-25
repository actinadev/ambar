# Security

Please report vulnerabilities privately through GitHub's *Security → Report a vulnerability* on this repository,
not in a public issue.

## What Ambar protects against

- **Eavesdropping and impersonation.** TLS always. The invite carries the fingerprint of the server's certificate;
  a client accepts that certificate and no other. A server that claims to be one you know with another certificate gets
  neither code nor password; accepting a new certificate takes `ambar logout --forget`.
- **Strangers**, also those inside your network. Every endpoint but `info`, `join` and `login` needs the token of a
  signed-in computer. Tokens are 256-bit, stored hashed on the server, and expire: after 30 days without use, or after
  12 hours when you do not stay signed in. Invites are single use and expire.
- **Guessing passwords.** Passwords are stored as Argon2id hashes. Wrong ones are limited per address and per account,
  an unknown name is answered like a wrong password, and strangers cannot lock an account by guessing.
- **A leaked link.** An invite for an existing account also needs its password and works for nobody else. A server link holds only the address
  and the certificate's fingerprint. A *reset* link does open the account until it is used: send it privately.
- **A lost computer.** `ambar devices` lists where you are signed in and ends sessions; a new password ends all others.
- **A malicious client** cannot write outside the project, overwrite others' locked files, or store content under a
  wrong hash.
- **A malicious server** cannot write outside a workspace: every path is validated by the client, and symlinks are
  not followed. It can of course send you files with bad content. Join only servers of people you trust.
- **Web pages** cannot use the local GUI: it needs a random token and checks the Host and Origin headers.

## What it does not

- Anyone who can log in to the host PC can read the repository, and reset any password with `ambar password reset`.
  Content is not encrypted on disk; use BitLocker or
  FileVault for that.
- Programs running as you can use your sign-in. On Windows the token in `config.json` is encrypted for your Windows
  user (DPAPI), so a copy of the file is useless elsewhere; on Linux and macOS only its file mode (`0600`) protects it.
- A backup contains the password hashes, and `ambar.db.before-v2*` in the data directory the token hashes from before
  the upgrade. Treat both like the server itself; delete those copies once you are happy with the new version.
- The address of a Discord webhook lets anybody post to that channel. It is stored in `host.json` on the host PC, and neither
  members nor logs ever see it. What is submitted (names, messages, file names) then also goes to Discord.
- Updates are trusted because they come from this repository over HTTPS and match the checksum next to them; releases are
  not signed. Ambar asks GitHub for the latest version about once a day (nothing else is sent), and installs only when told to.
- Members can read all projects of a server. There are no per-folder permissions yet.
- An AI agent with shell access can run any `ambar` command its user can. The MCP tools leave out administration on
  purpose, but they are a convenience, not a sandbox.
