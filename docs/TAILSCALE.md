# Connecting friends with Tailscale

Your project lives on one PC, the *host*. Friends need a way to reach it. There are three:

| | Setup | Who can try to connect | Use it when |
|---|---|---|---|
| **Tailscale** (recommended) | Install + log in, both sides | Only people you shared the PC with | You work from different homes |
| **LAN** (`ambar host --lan`) | Nothing | Everyone on your network | Same house, office or game jam |
| **Port forwarding** (`ambar host --public`) | Router settings | The whole internet | You cannot install Tailscale |

Ambar's own connection is encrypted and authenticated in all three. The difference is who can knock on the door:
with a forwarded port, bots find it within hours, and a flaw in Ambar would be exposed to all of them.
With Tailscale the port simply does not exist for anyone you did not invite.

## Host

1. Install Tailscale from <https://tailscale.com/download> and log in.
2. Run `ambar host` (or *Host a project* in the app). Ambar finds Tailscale by itself.
3. Open <https://login.tailscale.com/admin/machines>, find this PC, **⋯ → Share…**, and send the link to your friend.
   Sharing one machine is better than inviting them to your whole network: they can reach this PC and nothing else.
4. `ambar invite ayse` and send that link too.

The first time, Windows may ask whether Ambar may accept connections. Allow it on private networks. If you
dismissed the question, `ambar doctor` prints the command that fixes it.

## Friend

1. Install Tailscale, log in with their own account, and accept the share link.
2. Install Ambar, open the invite (`ambar join <link>`, or *I have an invite*) and choose a password.

The invite works once. On another computer the friend signs in with name and password instead; the *server link* in the
account menu (`ambar server-link`) tells that computer where the server is. It holds no secret.

## If it does not connect

Run `ambar doctor` on both PCs. The usual reasons, in order: the host PC is asleep or `ambar host` is not
running; Tailscale is logged out on one side; the share was not accepted; the firewall question was
declined. `tailscale ping <host name>` tells you whether the problem is Tailscale or Ambar.

## Port forwarding, if you must

Forward one TCP port (7420) to the host, run `ambar host --public --address your.public.address`, and create the
invites *after* that so that they contain the address. Keep Ambar up to date, insist on good passwords, and revoke people who have left with
`ambar revoke NAME`. Many providers put homes behind CGNAT, where forwarding cannot work; Tailscale still does.
