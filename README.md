# BeamSpeak

Text chat and voice with a small Rust server. Voice goes through the server, so
participants never see each other's IP addresses. In 3D, servers are the floors
of a tower: ride the lift, hear the lobbies you pass, and walk into a room to
join its channel.

| Crate | What it is |
| --- | --- |
| `crates/server` | The server |
| `crates/desktop` | Desktop client |
| `crates/web` | Browser client |
| `crates/spatial` | 3D client, for desktops and browsers |
| `crates/tower` | The tower without graphics: where things are, where one can walk, who hears whom |
| `crates/core` | Every client's rules, without I/O |
| `crates/browser` | Runs `core` on browser networking, WebRTC and sound |
| `crates/native` | Runs `core` on desktop networking, WebRTC and sound devices |
| `crates/relay` | Passes voice on to whoever is near. Part of the server, or for games to build in |
| `crates/accounts` | Service for accounts with passkeys, shared by several servers |
| `crates/pass` | Lets a central service vouch for users of many servers |
| `crates/voice` | Voice detection, jitter buffer, proximity, Opus, mixing |
| `crates/protocol` | Messages generated from `proto/` |
| `website` | The page at beamspeak.io |

[IMPLEMENTATION_PLAN.md](IMPLEMENTATION_PLAN.md) explains how these fit
together, and [proto/README.md](proto/README.md) describes the protocol.

## Run it

Linux needs the ALSA, Opus, Fontconfig, Wayland and xkbcommon (with X11)
development packages. `rust-toolchain.toml` picks the Rust version, which
`rustup` installs by itself.

```sh
scripts/build-web.sh   # only for the browser client
cargo run -p beamspeak-server -- --web-dir target/web

cargo run -p beamspeak-desktop
```

The tower needs a home server that knows the layout. This one has four servers
in it, of which the other three can be started the same way on their ports:

```sh
cargo run -p beamspeak-server -- --tower=crates/tower/examples/tower.json --web-dir target/web
cargo run -p beamspeak-server -- 127.0.0.1:8090
cargo run --release -p beamspeak-spatial
```

The browser client is at <http://127.0.0.1:8081>. Browsers can install it as an
app. It keeps itself on the device, fetches new versions in the background and
offers to refresh when one is ready. There, "Visit in 3D" leads
to the tower, which is a download of about 10 MB. Building it needs the
`wasm32-unknown-unknown` target and a `wasm-bindgen` CLI matching `Cargo.lock`.

Two desktop clients on one machine share a key, and so a name, unless one of them
gets `--identity other.key`. Use headphones: desktop clients have no echo
cancellation.

If your voice is cut off, or silence is not, measure your microphone with
`cargo run -p beamspeak-desktop -- --check-mic` and set `--gate` between the
quiet level and your speaking level.

## Names and invites

Everyone can choose a name when connecting. The client remembers it and uses it
on every server. Whoever leaves it empty goes by the name of their account, if
the server uses accounts; the browser client does not ask for another then. Where
two people in a channel share a name, both are shown with the start of their key.

You connect to one server directly, your home, and to the others in its list
through it. The desktop client lists the last few homes on its first page. "Make
this my home" below a server's channels connects to that one directly instead.

`--members` makes a server that only its owners, and whoever they invite,
can use. When it starts without an owner, it prints a link that makes one person
the owner. In the desktop and browser clients, owners get a "Members" page, where
they can invite people, cancel invites, and remove anyone,
connected or not. It needs `--store FILE`, a SQLite file that keeps them. An invite link lets in one
person, or as many as you choose, up to 100, within 7 days. Whoever you remove
cannot come back with a link made before. With a link for several people they
could still make another account, so cancel it if you do not trust them. It opens the browser client, or can be entered as the server's address in
any client.

### Unwanted messages and people

The options of a message or a person let anyone report or block them. Blocking
hides people and their agents, and with `--store` the server remembers it for
all devices of the user. Reports reach the owners as private messages, which
needs accounts, a store and an owner who has signed in. Owners can delete any
message that a channel keeps, and everyone can delete their own.

`--refuse-words FILE` has a server refuse messages and names with any of the words
in that file, one per line.

## Accounts

By default, a user is a device: each has a key of its own. With
`beamspeak-accounts`, users have an account with passkeys instead, and use it on
all of their devices and on several servers:

```sh
cargo run -p beamspeak-accounts -- public-key
cargo run -p beamspeak-accounts -- serve --url http://localhost:8082 --domain localhost \
  --server ws://127.0.0.1:8080
cargo run -p beamspeak-server -- --web-dir target/web \
  --trust-issuer PUBLIC_KEY --accounts http://localhost:8082
```

Connecting then includes signing in, once per device: users enter their name, or
a new one to create an account. The browser client asks a server first, so it
offers either to sign in or, if that is done, only to connect. The desktop and 3D
clients and the Android app open the browser for signing in. Each account has a name that no other has,
whatever the case of its letters. On the service's page, users can change it, add passkeys,
sign out devices, and get a link and QR code for using their account on another
device, such as a phone. They can also delete their account there. Servers with a
store ask the service every 10 minutes who did, and erase what they have of them.

Whoever runs the service can `list` accounts, `block` them, and `recover` one
whose passkeys are lost, which prints a link for making a new one. `--domain` is
what passkeys belong to: changing it makes all of them useless.

## Keeping messages

Normally a message reaches only those who are in the channel, and the server
forgets it at once. With `--store FILE`, owners can choose at the top of each
channel to keep messages for a day, a week, a month, a year or for good.
Everyone who enters then sees earlier messages, including those from before they
joined the server, and scrolling up loads more.

A shorter limit also deletes older messages, and "Not kept" deletes all of them.
A longer one applies only to messages from then on. Captions and what people say
nearby in the 3D client are never kept.

On servers with accounts and a store, `@NAME` in a message leaves a copy with
that person, and people can write to each other in private, up to ten at once.
Both are kept for 30 days unless those whom it concerns choose otherwise. The web
and desktop clients suggest names after an `@`, highlight messages that mention
you, and mark other channels where someone did.

Private conversations are listed below the channels. Enter `@NAME` there, or
choose the button beside someone's name, to begin one. "Call" adds voice, which
goes on while you read elsewhere. Someone has one call at a time, and in the text
clients it takes the place of voice in a channel.

Whoever runs the server can read what it keeps, private or not.

## Agents

A server with accounts and a store has an MCP endpoint at `/mcp`, for the
version of 2026-07-28 and no other. Give an AI client its URL, such as
`https://private.example.com/mcp`: it opens the browser, where you sign in with
your passkey and choose what the agent is called. As `@YOU/NAME` it can then

- read channels, its private conversations and what mentions it, as resources,
- write to channels, people and other agents with tools,
- hear of new messages with `subscriptions/listen`. While it listens to a
  channel, it is shown there and hears what is said even if nothing is kept,
- enter the tower, if the server has one, and walk around there,
- be woken by the events `mention`, `direct_message`, `channel_message` and
  `heard_nearby`, in clients with the MCP events extension. After a break, they
  go on with what was missed, except for what is not kept.

It can go where you can on that one server, but never does what only owners can.
Remove it on the account service's page, which takes effect within 15 minutes.

In the tower, others see it like anyone else. It walks to a channel, a person or
a floor, taking the lift by itself, and can follow someone. What people nearby
write or say with captions on reaches it as text, and it answers in bubbles. It
can enter the lobby and rooms of that one server only, and is gone ten minutes
after it was last heard of.

The client must be allowed to come back to where it says, which it states either
in a document at its `client_id` (CIMD) or by registering (DCR). A proxy in front
of the server has to pass on `/mcp` and `/.well-known/oauth-protected-resource`.

## Several servers

With `--tower`, a server offers others to everyone who connects to it. The
text clients list them down the left side, and the 3D client shows them as a
tower. The first server you connect to is home, and it reaches the others for
you, so only home ever sees your IP address. `--store FILE` keeps the list, and
`--tower=FILE` begins with the one in a JSON file.

Owners get a "Servers" page at home, where they add, rename, reorder and remove
servers. Everyone sees the change at once.

You can be in voice on one server while you read and write on another. "Talk
here" moves your voice. A dot marks servers you have opened that have new
messages, and a ring the one where you are in voice.

### Hosting a server for someone else's list

Say that a friend runs `wss://friend.example`, and `wss://home.example` should
list it:

```sh
beamspeak-server --store friend.sqlite --members --public-url wss://friend.example \
  --trust-gateway wss://home.example
```

1. It needs a TLS proxy in front that leads `friend.example` to port 8080, and
   the same port open for UDP, which is for voice.
2. When it starts, it prints a link that makes one person the owner.
3. The owner of `home.example` adds the server on the "Servers" page.
4. Whoever clicks on it there is asked for an invite. The friend makes those on
   the "Members" page. Pasting one there, rather than opening it, keeps the IP
   address hidden.

People then are known by the key of their device. To use the accounts of
`home.example` instead, add `--trust-issuer KEY --accounts URL` as it does, and
have whoever runs the account service add `--server wss://friend.example` to it.

Each server has its own members, channels and voice. A game world is a program of
its own with its own positions, so people hear each other nearby only within one
world. Voice in a channel does not depend on the world that someone plays in.

## Surviving the loss of a machine

One machine with a SQLite file is enough for most. To keep going when a machine
dies, run the same server on three, with NATS JetStream on each of them:

```sh
beamspeak-server 127.0.0.1:8080 --public-url wss://voice.example \
  --store nats://10.0.0.1:4222,10.0.0.2:4222,10.0.0.3:4222/voice --members
```

- One of them is active. The others stand by and do not listen until they take
  over: about 20 seconds after the active one vanishes, or at once if it is
  stopped. Clients reconnect by themselves, and voice comes back with them.
- Give each server, and the account service, a bucket of its own, which is the
  last part of the address. Create none by hand.
- The name in `--public-url` needs the address of every machine in DNS, and the
  proxy on each has to lead to whichever server listens.
- NATS needs two of its three servers, and `sync_interval: always` so that a
  power cut loses nothing. It has to be version 2.11 or later. Nobody else may
  reach it, as it holds everything.
- If NATS asks for a login, set `NATS_USER` and `NATS_PASSWORD`.
- Three copies are no backup, as a mistake reaches all of them.

What someone sends in the very moment of the loss can be gone. They do not see it
in the channel then.

## Backups

`beamspeak-store FROM TO` copies everything from one store into another that is
still empty, even while the first is in use. If interrupted, run it again. Either can be a file or on NATS, so
it makes backups, restores them, and moves a server from one machine to three.

For all stores of a machine at once, list them in `/etc/beamspeak/stores`, one
per line with a name and the place:

```sh
beamspeak-backup save >backup.tar
beamspeak-backup restore <backup.tar   # before starting the servers
```

`scripts/fetch-backup.sh HOST FOLDER` is for a scheduled job at home. It fetches
a backup over SSH, checks it, and deletes those older than 30 days. Its key can
be limited to this one command, as described there, and nothing at home has to be
reachable. Have something tell you when the job fails or no longer runs.

Backups contain every message that is kept, in readable form. Messages that were
deleted since stay in old backups until those are deleted too, and come back if
you restore one. The key that signs passes is not included: keep `issuer.key`
yourself, as without it servers no longer know the account service.

## The tower

| Key | |
| --- | --- |
| WASD or arrows, Shift | Walk, run |
| R, F | Send the lift up or down. Everyone on it comes along |
| E | Call the lift to your floor |
| Enter | Say something in a bubble that nearby people see for a few seconds |
| X | Go to the text view, in browsers |
| V, M, C | Voice, mute, captions |
| T | Arrange, for owners: drag servers and rooms around |
| P | Take out your phone, or put it away |
| Mouse wheel | Zoom |

A server that does not let you in, such as one that needs an invite, is behind a
red barrier. In a place that belongs to another server, only people on that
server hear you. Everyone in the tower can still see that you are there.

Your phone has your private conversations and calls. Others see you bent over it,
though not what is on it. Calls and the tower do not exclude each other: if you
are in voice, people nearby hear you while you talk on the phone, and you hear
them.

Whoever is not in voice has a red, crossed out speaker over their head, as they
hear nobody. A red, crossed out microphone means that they hear you, but have
muted themselves.

On phones, a thumbstick walks, pushing far beyond it runs, and two fingers zoom.

The text clients have a "3D" button that leads there. In the desktop client it
needs `beamspeak-tower`, which the packages include.

On the lift you hear the lobbies on both sides, on this floor and those above
and below. They fade as you walk down a corridor, while rooms get louder near
their doors. Being heard works the same way. People who use a server with the
other clients stand around the table in the lobby or room of their channel.

The file for `--tower=FILE` lists floors from the ground up, each with a server on the
`left`, on the `right`, or both. Owners can rearrange it. With `--members` that is
whoever used the first link; otherwise start the home server with `--owner KEY`,
as printed by `beamspeak-desktop --show-key`.
Everybody sees the change at once. The server keeps it in its `--store`, and
leaves the file as it was.

Everyone who wants to meet in a tower connects to the same home server. It
reaches the other servers on their behalf, so those never see their IP
addresses. The other servers need no changes, unless they have an allowlist or
a trusted issuer: then they must also allow the home server with
`--trust-gateway URL`.

The text clients list the same servers down the left side; see "Several
servers".

## Captions

The desktop, 3D and Android clients can write down what you say, for whoever would
hear you. Turn that on while in voice with the button, F4, or `--captions` from the
start. Everyone, including those in browsers, sees the captions; browsers cannot
make them.

On computers, speech is recognized on your machine by one of these, and never on
the server:

- [Hex](https://github.com/anomalyco/hex), if it is running. Its own dictation goes
  first.
- A model that transcribe.cpp supports, loaded into the client itself. This needs
  CMake and a C++ compiler to build:

  ```sh
  cargo run --release -p beamspeak-desktop --features speech-model -- --speech-model MODEL.gguf
  ```

On Android 13 and later, the phone's own recognition does it, without a network.
If a phone has none, the speech service chosen in Android's settings does. Should
that app have access to the internet, BeamSpeak asks you first, because it cannot
tell whether what you say then stays on the phone. The service has to accept sound
from other apps.

## Other machines

```sh
cargo run -p beamspeak-server -- 0.0.0.0:8080 --web-dir target/web --web-addr 0.0.0.0:8081
cargo run -p beamspeak-desktop -- ws://SERVER:8080
```

- Clients that connect by host name or through a proxy need the server to know
  that name: `--public-url wss://voice.example.com`. It then refuses every other
  address, including its own IP.
- Browsers allow the microphone only on `https://` or localhost, so remote
  browser users need a TLS proxy in front of both ports.
- Open the server's TCP port, and the UDP port with the same number for voice.
  Voice goes straight to that UDP port, never through a proxy.
- Voice also accepts TCP on that port, for browsers and networks without UDP, such
  as Vanadium with its default settings. That needs a server that listens
  elsewhere, as behind a TLS proxy on the same machine. The server prints whether
  it works.
- A server with a tower or `--gateway-to` needs one more port, by default the
  next one: 8081 beside 8080.
- The server prints the address where it expects voice. If that is not one that
  others can reach, as behind a router, pass `--voice-address IP`.
- `--voice-workers 4` uses more threads for hundreds of people in voice, and as
  many ports, counting up.
- `--direct-voice` turns the relay off for small private servers: people in voice
  then connect to each other, see each other's IP addresses, and must each allow
  that when connecting. This may need `--ice-server turn:HOST:3478,USER,PASSWORD`,
  which is untested.

- `--max-clients COUNT` limits how many can be connected to an open server.

## Packages and deployment

These need [just](https://just.systems):

```sh
just package arch      # on Arch
just package debian    # for x64 and ARM; needs Docker
just package windows   # for x64 and ARM; needs Docker
just package macos     # on a Mac, for both kinds
just package ios       # on a Mac, an archive for the App Store
just package android   # needs Docker
just publish linux     # to the feeds for Debian and Arch
just publish windows   # as files to download; also macos and android
just publish github    # whatever is built, as a release there
just publish-archive   # the files for all platforms, with a list of them
```

Those for computers have the desktop and the 3D client, called `beamspeak` and
`beamspeak-tower`. Packages go to `target/packages/v<version>-<build>/`, each
with a manifest that says from which commit it is. To publish the same version
again, raise `build` in `packaging/release.env`; for a new one, change `version`
there and in `Cargo.toml`.

- Packages are only made from a clean Git tree. To try something, set
  `BEAMSPEAK_PACKAGE_LOCAL=1`: these go to `target/packages/local/` and cannot be
  published.
- Publishing needs `FORGEJO_ACCESS_TOKEN`, with permission to write packages, or
  for GitHub a `gh` that is signed in, but
  not with `--dry-run`, which only checks the packages and says where they would
  go.
- The macOS app is signed and notarized. This needs Xcode, CMake and jq, the name of a
  "Developer ID Application" certificate in `BEAMSPEAK_MACOS_SIGN_IDENTITY`, and a
  profile of `xcrun notarytool store-credentials` in
  `BEAMSPEAK_MACOS_NOTARY_PROFILE`. Local ones need neither, and run only on the
  Mac that made them.
- The programs for Windows are not signed, so Windows warns about them. They
  need no installation.
- The Android app is signed with the key in `~/.config/beamspeak/android.p12`, whose
  password is in `android.password` beside it. `BEAMSPEAK_ANDROID_KEY` names another
  one, without the ending. Keep a copy of both files: Android installs an update
  only if it has the same signature.
- The app for iPhones and iPads needs Xcode and XcodeGen, and is not signed: open the
  archive in Xcode, which signs and uploads it. It is not in the App Store yet.
  `apps/apple/scripts/test.sh` tries it in a simulator.

On Android, [Obtainium](https://obtainium.imranr.dev) installs the app and its
updates from `https://github.com/rfhold/beamspeak`.

To get updates on Debian, save the
[key](https://git.holdenitdown.net/api/packages/rfhold/debian/repository.key) as
`/etc/apt/keyrings/rfhold-debian.asc`, and add this source:

```text
deb [signed-by=/etc/apt/keyrings/rfhold-debian.asc] https://git.holdenitdown.net/api/packages/rfhold/debian trixie main
```

On Arch, import the
[key](https://git.holdenitdown.net/api/packages/rfhold/arch/repository.key) with
`pacman-key --add` and `--lsign-key`, and add this to `/etc/pacman.conf`:

```ini
[rfhold.beamspeak.git.holdenitdown.net]
SigLevel = Required
Server = https://git.holdenitdown.net/api/packages/rfhold/arch/beamspeak/$arch
```

Check that the fingerprints are `079DAB356BC9ADAC153D0CA391CC5E7E0C22DBF9` for
Debian and `CCB4720047B4EC562427C25900CE9E4919AD3CB3` for Arch.

### The servers

```sh
just web               # the browser client
just package server    # with the browser client and the account service; needs Docker
just deploy            # installs that on the machine behind beamspeak.io
```

`infra/pulumi` describes a Hetzner machine, or three, the DNS records and what
runs there: all servers and the account service, each as a user of its own, and
Caddy for TLS. `just deploy` needs the tokens for Hetzner, Cloudflare and the Pulumi
backend, and must run from an address in `adminCidrs`. The private server's tower
has the others in it, never the other way around.

A machine costs the same while it is switched off, so spinning down deletes it:

```sh
just spin down ~/backups                            # a last backup, then away with it
just spin up ~/backups/beamspeak-20261225T120000Z.tar
```

The servers stop for the last backup, which is restored on this computer to see
that it works. Pulumi then asks before it deletes anything, and if you decline,
the servers start again. The address, DNS records and keys stay. The same way
back also replaces a machine that was lost. New machines get new certificates,
and Let's Encrypt gives only five a week for the same name.

`backupKeys` in the stack's configuration lists the public SSH keys that may
fetch backups from the machine, and can do nothing else there. A new machine
refuses to start without a backup, unless told to begin with `none`.

### Three machines

With `machines: 3` in the configuration there are three of them in one location,
on separate hardware, and everything goes on when one dies. Each runs NATS, all
servers and Caddy, and the names lead to all three.

- To change between one and three, spin down, set `machines`, and spin up with
  the backup.
- Each machine gets its own certificates. Whoever checks a name may ask any
  machine, so they pass such questions on to each other. That makes three
  certificates per name each time, so spinning up twice within a week reaches
  the limit of Let's Encrypt. Caddy then tries ZeroSSL.
- The machines talk over a private network at Hetzner, where NATS needs a
  password but nothing is encrypted.
- Deploying goes through the machines one by one. Clients reconnect a few times.

## Security

- A user is an Ed25519 key. By default anyone may join; restrict that with
  `--allowlist FILE`, one key per line from `beamspeak-desktop --show-key`.
- For many servers with one central service, start them with
  `--trust-issuer KEY`. The service then signs short-lived passes with
  `beamspeak_pass::Issuer`. `crates/accounts` does this, and
  programs built on `crates/native` can show passes from other services.
- Logins are bound to the address the user connected to, so a malicious server
  cannot pass them on to another.
- What people say they are called proves nothing, unlike the name of an account.
  Anyone can choose any alias, or make a key that starts with
  the same 8 digits as another.
- An agent can read all that its person can in channels, and what it reads may
  try to talk it into something. Its messages show that it is an agent.
- Whoever gets hold of an invite link that still works can use it, and whoever sees the
  server's log before you can become the owner.
- Whoever has the account service's `issuer.key` can be anyone on its servers.
- Devices that were signed out, and accounts that were blocked, can stay for up
  to 15 minutes. While the service is down, nobody can log in, and those who are
  connected drop out within 15 minutes.
- Anyone can make any number of accounts, so blocking one does not keep a person
  away.
- Connections are unencrypted without a TLS proxy. Voice is always encrypted,
  but its keys are exchanged through the server, so the server must be trusted.
- Only whoever runs the server sees your IP address. Clients refuse voice on
  servers that would show it to others, unless you allow direct voice.
- Whoever runs the server could also listen in, since it relays the voice.
- A home server sees the IP addresses of those who reach other servers through
  it, and could read and change their text there, or act as them. Voice to those
  servers stays encrypted on the way through. So visit through servers you trust.
- The 3D client reports its own position, so a modified one can listen anywhere
  in the tower.
- The browser keeps its key unencrypted in local storage.
- Messages are shown as Markdown, but never load images or HTML, and their
  links open only `http` and `https` addresses.
- Never give away a build with the `driver` feature: it lets other programs
  control the window.
- This has not had a security review.

## Test it

```sh
cargo test --workspace
scripts/test-desktop-client.sh    # these use a temporary virtual sink,
scripts/test-spatial-client.sh    # never the real microphone or speakers
scripts/test-browser.sh           # needs Firefox and Node.js 22+
scripts/test-relay.sh             # so does this, and a network
scripts/test-privacy.sh           # who learns whose IP address
scripts/test-captions.sh SPEECH.wav    # needs Hex running
```

`cargo run -p beamspeak-desktop --example preview` draws the window with sample
content into `target/preview`, which helps when changing how it looks.

`cargo run --release -p beamspeak-relay --example load -- --help` measures how
many players the voice relay can take. With `--converge --players 100`, everyone
walks from 30 cells to one spot, reported second by second.

After editing `proto/`, run `buf generate`.

## License

[Apache 2.0](LICENSE). The [fonts](crates/desktop/fonts/OFL.txt) and
[icons](crates/desktop/icons/LICENSE) come with licenses of their own.
