# BeamSpeak

Text chat, voice, calls and screen sharing with a small Rust server. Voice and
video go through the server, so participants never see each other's IP addresses.
In 3D, servers are the floors
of a tower: ride the lift, hear the lobbies you pass, and walk into a room to
join its channel.

| Crate | What it is |
| --- | --- |
| `crates/server` | The server |
| `crates/desktop` | Desktop client |
| `crates/web` | Browser client |
| `crates/spatial` | 3D client, for desktops and browsers |
| `crates/tower` | The tower without graphics: where things are, where one can walk, who hears whom |
| `crates/core` | Every client's rules, including private conversations and key exchange |
| `crates/media` | Encrypts and authenticates voice frames before WebRTC |
| `crates/store` | Storage, encrypted backups and migration |
| `crates/browser` | Runs `core` on browser networking, WebRTC and sound |
| `crates/native` | Runs `core` on desktop networking, WebRTC and sound devices |
| `crates/relay` | Passes voice on to whoever is near. Part of the server, or for games to build in |
| `crates/accounts` | Service for accounts with passkeys, shared by several servers |
| `crates/pass` | Lets a central service vouch for users of many servers |
| `crates/voice` | Voice detection, jitter buffer, proximity, Opus, mixing |
| `crates/video` | Encodes and decodes VP9 with libvpx, which is a submodule |
| `crates/capture` | Screens, windows and cameras on desktops, through each system's own dialog |
| `crates/phone` | What the apps for Android, iPhones and iPads share |
| `crates/protocol` | Messages generated from `proto/` |
| `website` | The page at beamspeak.io |

[IMPLEMENTATION_PLAN.md](IMPLEMENTATION_PLAN.md) explains how these fit
together, and [proto/README.md](proto/README.md) describes the protocol.

## Run it

Linux needs the ALSA, Opus, Fontconfig, PipeWire, Wayland and xkbcommon (with X11)
development packages, and libclang. `rust-toolchain.toml` picks the Rust version,
which `rustup` installs by itself. Release builds for x64 also need `nasm`. Without
it, a debug build encodes video slowly.

```sh
git submodule update --init   # libvpx, for video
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

Two desktop clients in one profile share a key. The desktop needs a working
Secret Service on Linux, Keychain on macOS or Credential Manager on Windows.
For isolated tests `--identity other.key` uses a plain file instead. Keep that
file private. Use headphones: desktop clients have no echo
cancellation.

On desktop you can choose a microphone for the current session. If you
unplug it, select another input or return to the system default.
If your voice is cut off, or silence is not, measure your microphone with
`cargo run -p beamspeak-desktop -- --check-mic` and set `--gate` between the
quiet level and your speaking level.

## Names and invites

Everyone can choose a name when connecting. The client remembers it and uses it
on every server. Whoever leaves it empty goes by the name of their account, if
the server uses accounts; the browser client does not ask for another then. Where
two people in a channel share a name, both are shown with the start of their key.

You connect to one server directly, your home, and to the others in its list
through it. The welcome screen lists recent homes. "Make
this my home" below a server's channels connects to that one directly instead.

When you reopen the app or refresh the page, BeamSpeak tries your last home
and text channel. It leaves your microphone, camera and screen sharing off.
Choose **Leave this server** to stop automatic return and see the welcome
screen again. An invite or an explicit destination takes priority.

Linked devices renew their short-lived passes automatically. A temporary
outage can interrupt voice and messages. The app retries the connection
and tries to restore ongoing voice. Check delivery before resending a
message. If someone signs out this device, sign in again to reconnect.

The first page of every client is yours alone: your contacts, and the servers and
channels that you can enter. Nobody sees that
you read one. Others see you when you write, when you are in voice, or when you
walk around in the tower. In a call you see everyone who can hear you, including
those who are muted.

### Who may come in

`--members` makes a server that only its owners, and whoever they invite, can
use. When it starts without an owner, it prints a link that makes one person the
owner. It needs `--store FILE`, a SQLite file that keeps the members. In the
desktop and browser clients, owners get a "Members" page, where they can invite
people, cancel invites, and remove anyone.

An invite link lets in one person, or as many as you choose, up to 100, within 7
days. It opens the browser client, or can be entered as the server's address in
any client. It makes someone an ordinary member. It never puts them into a
channel or makes them a contact. Whoever you remove cannot come back with a link
made before. With a link for several people they could still make another
account, so cancel it if you do not trust them.

Only owners can invite at first. On the "Members" page they can let selected
members or any member do so. Those people can create and share links, and nothing
else that owners can do. Their links stop working once they may no longer invite.

### Channels

Open a channel by name to read it quietly. On a server with persistent
storage, the last 100 unlisted channels you open return as personal
shortcuts when you reconnect. Your other devices and agents on that
account can see them. Reading through an agent does not add a shortcut.
Other members can still open the same name. A shortcut does not make
the channel private.

Owners can use **Create channel** to list a name for everyone with access.
Choose invite-only access to restrict who can enter. If a channel from an
older version is missing from the list, open it by name first. Creating a
listing preserves the messages still kept there. It cannot replace an
existing channel's access rules.

Any member can enter an open channel. Owners can make a channel private: then
only owners and those who were let in can enter or find it. Each channel has its
own choice of who can invite to it.

An invite to a channel shows what it leads to before someone accepts. Someone who
is not a member of the server becomes a guest: they see that channel, and
neither the members nor the other channels. Guests can invite others only if an
owner selects them. In a private channel, and as a guest, people read what is
written from then on. Owners can choose to show what the channel kept before.

"Close channel" only leaves the view. "Give up my access" is for guests, and for
members in a private channel: it ends the access that an invite gave them. When
an owner takes back access, voice, live messages and agents stop there at once.
An app can still have what it received before.

If an owner opens a private channel to every member, all of them can read
everything that it kept. Someone who accepted an invite to an open channel stays
in it if it becomes private later.

### Contacts

Nobody can write to or call someone in private before both accept. This needs a
server with accounts, and holds on every server with the same account service.
In a group, every two people have to be contacts.

- Create a contact link on the first page, or show it as a QR code. Whoever has
  it can ask, and you decide. You can replace it or turn it off.
- The options of a message in a channel let you ask its author. A request carries
  no text.
- Someone you decline does not learn of it. A new request from them within 30
  days does not reach you.
- Removing a contact ends your private calls. Both of you keep what was written.

Contacts do not see when you are online, and nobody can search for you. You can
turn on each: online status for contacts, and being found by name on one server.
Neither tells where you are. If you write to a contact on a server that you share,
they learn that you are a member there.

### Unwanted messages and people

The options of a message or a person let anyone report or block them. Blocking
hides people and their agents and ends that they are contacts. With an account or
on a server with a store, it works on all devices of the user. Otherwise it lasts
until the app closes. Reports reach the owners as private messages, which
needs accounts, a store and an owner who has signed in. A report does not let
either side write to the other. Owners can delete any
message that a channel keeps, and everyone can delete their own.

`--refuse-words FILE` checks names and messages the server can read against a
list of words, one per line. Reporting a private message shares the selected
text and your explanation with the server and the owners handling the report.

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
Members who enter an open channel then see earlier messages, including those from
before they joined the server, and scrolling up loads more. [Channels](#channels)
says what others see.

A shorter limit also deletes older messages, and "Not kept" deletes all of them.
A longer one applies only to messages from then on. Captions and what people say
nearby in the 3D client are never kept.

On servers with accounts and a store, `@NAME` in a message leaves a copy with
that person if they can enter the channel. [Contacts](#contacts) can write to each
other in private, up to ten at once.
Both are kept for 30 days unless those whom it concerns choose otherwise. The web
and desktop clients suggest names after an `@`, highlight messages that mention
you, and mark other channels where someone did.

Private conversations are listed below the channels. Enter the `@NAME` of a
contact there, or choose the button beside their name, to begin one. "Call" adds voice, which
goes on while you read elsewhere. Someone has one call at a time, and in the text
clients it takes the place of voice in a channel.

### Who can read a conversation

The heading says **End-to-end encrypted** for a private conversation between
people. Each device encrypts new messages for the other devices in that
conversation. The server still sees who talks to whom, when, message sizes
and whom you mention. Earlier messages and reports can appear with an
**Unencrypted** label. Channels, typed bubbles in the tower and conversations
with an agent are readable by the server.

A device can read history for which it has keys. Signing in on a new device
or recovering a passkey does not restore old keys. Keep your old device if you
need that history. An offline device can receive new conversations while it
has unused keys at the account service. If nobody on a recipient's account has
one, sending fails. Ask them to reconnect, then try again.

An encrypted mention stays in your inbox for the shorter of the two limits
in effect when it was sent: the conversation's and your inbox's. If either
keeps nothing, you only see it live.

## Calls and notifications

"Call" makes the devices of everyone else in a private conversation ring for up to
45 seconds. They can answer or decline on any device, and the others stop. A call
that nobody answered stays in the conversation as a missed call. Channels never
ring, and agents cannot call.

Clients can show a system notification for private messages, calls, contact
requests and mentions, but never for other messages in a channel. The bell in a
conversation or channel turns its notifications off on all your devices. Browsers
ask for permission first, and need an open tab. The desktop client can keep
running when its window is closed.

A phone notifies you only while the app is connected, as during voice. Waking a
closed app needs the push services of Apple and Google. The protocol is ready for
them, but no client uses them yet.

## Sharing screens and cameras

While in voice, share a screen, a window or a camera with the buttons there. The
system's own dialog asks what to show. Others see an offer, and nothing of the
picture reaches them before they choose "Watch". You see who watches. Four things
can be shared at once in a channel or call, two of them by the same person.

| Where | Screens and windows | Sound of the screen | Cameras |
| --- | --- | --- | --- |
| Linux | Yes, through the desktop portal and PipeWire | No | Yes |
| macOS | From macOS 14 | Yes | Yes |
| Windows | Yes | No | Yes |
| Browsers on computers | Yes | If the browser offers it | Yes |
| Browsers on phones | If the browser can | If the browser offers it | Yes |
| Android | Yes | Yes, of apps that allow it | Yes |
| iPhone and iPad | From iOS 27 | Yes | Yes |

Everyone can watch. In the tower, a large screen takes the place of the head of
whoever shares, for those who could also hear them. Shares reach only people on the
same server, and not those met through a door to another one.

Screens have up to 1920x1080 pixels. One viewer of a full screen takes about
2.5 Mbit/s from the server, or 1.1 GB an hour.

## Files

Messages can have up to ten files of up to 25 MB each. Pictures show in the
conversation. Browsers and phones also play video and sound there. In the
desktop and browser towers, press X to attach or save files in chat.
Audio and video open in the system player on desktop and in the page
in a browser. SVG and HTML files are never drawn.

Each file is encrypted on the device with a key of its own, which is in the message.
So in an encrypted conversation the server cannot open files, and in a channel it
could. The clients remove the place, time and camera from JPEG, PNG, WebP, HEIC, AVIF
and JPEG XL pictures, from raw photos in TIFF formats such as DNG, and from MP4 and MOV
videos. Other files stay as they are.

A server keeps files only with `--files-dir FOLDER`, and only encrypted. A file goes
with its message. Where messages are not kept, files go after an hour. Whoever
reports an encrypted message also gives its files to the owners. The report has copies
of the files, which stay when the message goes. The copies of all reports together can
take as much space again as the files. Beyond that, or after 100 copies from one person,
a report comes without files.

### What owners decide

On the "Members" page, owners choose who can send files, who can share screens and
cameras, and how much space all files may take, which is 5 GB at first. Each file
counts as at least 64 KB. Both begin
with the members, without guests. `--files` and `--sharing` set another beginning,
such as `nobody` for a server that is open to strangers.

## Agents

A server with accounts and a store has an MCP endpoint at `/mcp`, for the
version of 2026-07-28 and no other. Give an AI client its URL, such as
`https://private.example.com/mcp`: it opens the browser, where you sign in with
your passkey and choose a default agent name. As `@YOU/NAME` it can then

- read channels, its private conversations and what mentions it, as resources,
- write with tools to channels, to you and your other agents, and to people who
  wrote to it first,
- hear of new messages with `subscriptions/listen`. While it listens to a
  channel, it hears what is said even if nothing is kept,
- enter the tower, if the server has one, and walk around there,
- be woken by the events `mention`, `direct_message`, `channel_message` and
  `heard_nearby`, in clients with the MCP events extension. After a break, they
  go on with what was missed, except for what is not kept.

It can go where you can on that one server, but never does what only owners can.
It cannot accept or ask contacts for you. Someone else can start to talk to it
only if you and they are contacts. When that ends, a server learns of it from
either of your apps. Until one of them connects there, an agent can go on in a
conversation that it is in already, for up to 30 days.
Revoke a connection on the account service's page. Access ends within 15 minutes.

### Several agents on one connection

Every authorized MCP client on the same account and server can use all your
agents there. This includes clients you authorized before this change. Each client
can read their private conversations, write as them and create or delete them.
Review your connections before you upgrade.

Use `list_agents` or read `beamspeak://agents`. Use `create_agent` with
`{"name":"scout"}`. `delete_agent` takes the same input. Deletion ends the
agent's streams across sessions and reserves its name permanently on that
account and server. Conversation history follows its usual retention rules.
If you delete the default, specify another agent on each request.

- Pass `agent` to a tool, for example `send_message` with
  `{"agent":"scout","channel":"lobby","text":"Hello"}`.
- Read or subscribe to `beamspeak://agents/scout/mentions` or
  `beamspeak://agents/scout/directs`. The same prefix works for other resource
  paths. One subscription can include several agents.
- For `mention` or `direct_message`, pass `{"agent":"scout"}` as event arguments.
  For `channel_message`, add `"channel":"lobby"`. Each watch has its own cursor.
  The agent skips its own messages.

Each choice applies to one request. Without a choice, the login default applies.

### OpenCode Desktop

With MCP Apps enabled (`mcp_apps`), run `/beamspeak:agents` in a session.
OpenCode calls `manage_agents`. Move the resulting card to the side panel
to keep it open. Create and delete use the same authenticated MCP connection.
Check OpenCode for permission requests. Deletion stops streams across sessions
and reserves the name permanently. Remove watches separately in each session.
You can remove the old BeamSpeak GUI plugin. Existing watches keep running.

Choose an agent, action and source. Paste the generated command into the
intended local session and submit it. OpenCode runs the prompt there because
only the session can authorize new event watches. These commands also work
without MCP Apps:

```text
/beamspeak:bind scout mentions
/beamspeak:bind scout dms
/beamspeak:bind scout #lobby
/beamspeak:bindings
/beamspeak:unbind scout #lobby
```

The examples assume the MCP alias `beamspeak`. For another alias, set it in
the panel or supply it twice: `/office:bind scout mentions office`.
Use `/office:agents office` to open that server's manager.
Check the session for the outcome. Unbind asks for one exact match.
For a retired agent or a removed channel, type the unbind command with
the old names. The panel cannot check or remove watches before deletion.
Each watch sends the message and the agent name to the session.
Overlapping watches can deliver the same message twice. The panel asks the
agent to reply only when appropriate. For a DM that needs time, the agent
can acknowledge it once. If the answer is close, it skips the acknowledgment.

### Agents in the tower

In the tower, others see the agent like anyone else. It walks to a channel, a person or
a floor, taking the lift by itself, and can follow someone. What people nearby
write in bubbles reaches it as text, and it answers in bubbles. Agents receive
neither voice nor speech captions. An agent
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
export BEAMSPEAK_STORE_KEY=/etc/beamspeak/store.key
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

## Encrypted stores

Public servers with a store and public account services require SQLCipher.
Keep the database key and a different backup key outside the data directory.
Each file holds 32 random bytes written as 64 hex digits. For a fresh install,
in a private directory, run this once:

```sh
export BEAMSPEAK_STORE_KEY="$PWD/store.key"
export BEAMSPEAK_BACKUP_KEY="$PWD/backup.key"
(umask 077; set -Ce; openssl rand -hex 32 >store.key; openssl rand -hex 32 >backup.key)
```

Give the services read access only to the store key. Keep secure, recoverable
copies of both keys and `issuer.key` separately. A backup without its key
cannot restore a server. Plain SQLite and NATS remain available for local
tests. Public deployments use one machine.

### Upgrading to protocol 7

Protocol 7 adds calls that ring, notifications, sharing and files. The account
service, all servers and all clients have to change together, as older versions
cannot connect. The stores of protocol 6 work as they are. Back them up first, and
start the account service before the servers.

Sharing needs one more open port per server, see [Other machines](#other-machines).
Files need `--files-dir`.

### Upgrading to protocol 6

Protocol 6 adds contacts, private channels and quiet reading. The account
service, all servers and all clients have to change together, as older versions
cannot connect. The stores of protocol 5 work as they are. Back them up first,
and start the account service before the servers.

After that, every channel is open to members and only owners can invite, as
before. Earlier private conversations stay readable. To write in them again,
people first accept each other as contacts.

### Upgrading from protocol 4

Schedule downtime for the account service and all servers. Prepare compatible
clients first. Older clients cannot join or read new messages. Before changing
anything, stop writes, back up **every** store with the old tools and check that
each copy restores. Secure these copies as plaintext.

Work on offline copies. For each database use a fresh destination and the new
tools, with both key paths set:

```sh
beamspeak-store --import-plaintext old.sqlite new.sqlite
beamspeak-store --backup-to new.sqlite test-backup.sqlite
beamspeak-store --backup-from test-backup.sqlite restored.sqlite
beamspeak-store restored.sqlite
```

Check the copied record counts, owners, memberships and history in isolation.
Stop on any mismatch. Keep the originals and their sidecar files together.
Point services at the verified new files with the right ownership. Start
accounts first, then the servers. Check login, a private message, a call and
a fresh backup before reopening access. Until writes resume, rollback means
stopping the new services and restoring the old binaries and original files.
After writes resume that would lose new data. Preserve both sets and reconcile
them before any rollback. Import protects the file at rest; it cannot give old
messages end-to-end encryption.

## Backups

`beamspeak-store FROM TO` copies a store to an empty destination even while
the source is in use. If interrupted, run the same copy again. Use `--backup-to`
when saving and `--backup-from` when restoring to select the separate backup key.

For all stores of a machine at once, list them in `/etc/beamspeak/stores`, one
per line with a name and the place. The packaged tools use `/etc/beamspeak/store.key`
and `/etc/beamspeak/backup.key`:

```sh
beamspeak-backup save >backup.tar
beamspeak-backup restore <backup.tar   # before starting the servers
```

`scripts/fetch-backup.sh HOST FOLDER` is for a scheduled job at home. It fetches
a backup over SSH, checks it, and deletes those older than 30 days. Its key can
be limited to this one command, as described there, and nothing at home has to be
reachable. Have something tell you when the job fails or no longer runs.

Files that people sent are not in the backup. After a restore onto a new disk, the
messages are back, and their files show as gone.

The tar contains encrypted SQLite files, their names and checksums. Messages
deleted since the backup can come back on restore. The keys stay outside the
archive. Keep each backup key for as long as you need its backups.
After a restore the account service discards the snapshot's supply of one-use
keys. Users must reconnect to replenish them before they can receive new
private messages. Use `beamspeak-store` for backups and restores. A file copy
of a live database can reissue keys that devices have already used.

If you reinstall the app, your device identity may survive without the local
message archive. On reconnect the app replaces its unused public keys. This
allows new conversations to reach the device again. It cannot recover messages
sent to keys that disappeared, including messages already in flight.

## The tower

| Key | |
| --- | --- |
| WASD or arrows, Shift | Walk, run |
| R, F | Send the lift up or down. Everyone on it comes along |
| E | Call the lift to your floor |
| Enter | Say something in a bubble that nearby people see for a few seconds |
| X | Open chat and settings. In a browser, choose Channels → Open text client to leave 3D |
| V, M, C | Voice, mute, captions |
| G, B | Share a screen or window, share a camera |
| T | Arrange, for owners: drag servers and rooms around |
| P | Take out your phone, or put it away |
| Mouse wheel | Zoom |

A server that does not let you in, such as one that needs an invite, is behind a
red barrier. In a place that belongs to another server, only people on that
server hear you. Everyone in the tower can still see that you are there. On the floors of other
servers, people see you and your bubbles only while you are in voice.

Your phone has your private conversations and calls. Others see you bent over it,
though not what is on it. **For a private call, leave tower voice (V).** If you
keep both on, people nearby can hear your side of the call and see your captions.

Whoever is not in voice has a red, crossed out speaker over their head, as they
hear nobody. A red, crossed out microphone means that they hear you, but have
muted themselves.

On Android, iPhone and iPad, choose **Visit in 3D**. Anyone in the tower
can see where you walk. Join voice separately to use the microphone.
Use the thumbstick to walk. Push farther to run. Pinch to zoom.
Open the panels to read home channels, send messages or manage the
server while your avatar stays in the tower. A private call on the same
server turns off nearby voice. Join voice again when you want people
nearby to hear you. For screen or camera sharing in a call, leave the
mobile tower first. Switching servers leaves the tower.
Owners can use **Servers** to swap positions and move rooms closer
to the lift or farther away. In the desktop tower, preview and accept
home channel invitations in the panels. Use the text client for other
server invitations.

The text clients have a "3D" button that leads there. In the desktop client it
needs `beamspeak-tower`, which the packages include.

On the lift you hear the lobbies on both sides, on this floor and those above
and below. They fade as you walk down a corridor, while rooms get louder near
their doors. Being heard works the same way. People who are in voice with the
other clients stand around the table in the lobby or room of their channel.
A private channel cannot be a room of the tower.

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

The native desktop, 3D and phone clients can write down what you say, for whoever would
hear you. Turn that on while in voice with the button, F4, or `--captions` from the
start. Everyone, including those in browsers, sees the captions.

Web chat and the browser tower can also make captions with the default microphone if the
browser supports on-device recognition and has your language installed.
BeamSpeak never switches to online recognition.

In the native desktop apps, speech is recognized on your machine by one of these, and never on
the server:

- [Hex](https://github.com/anomalyco/hex), if it is running. Its own dictation goes
  first.
- A model that transcribe.cpp supports, loaded into the client itself. This needs
  CMake and a C++ compiler to build:

  ```sh
  cargo run --release -p beamspeak-desktop --features speech-model -- --speech-model MODEL.gguf
  ```

Phones require on-device speech recognition. On Android 13 and later, a fallback
speech service must accept audio from other apps and lack internet permission.
If local recognition is unavailable, captions stay off.

## Other machines

```sh
cargo run -p beamspeak-server -- --public-url wss://voice.example.com --web-dir target/web
cargo run -p beamspeak-desktop -- wss://voice.example.com
```

- Clients that connect by host name or through a proxy need the server to know
  that name: `--public-url wss://voice.example.com`. It then refuses every other
  address, including its own IP.
- Put a TLS proxy on the same machine. Send WebSocket upgrades to
  `127.0.0.1:8080` and web traffic to `127.0.0.1:8081`. Clients require
  `wss://` and `https://` outside loopback. Voice in the browser needs
  `RTCRtpScriptTransform`; a browser without it can still use text chat.
- Open the proxy's HTTPS port and the server's UDP port for voice.
  Voice goes straight to that UDP port, never through the web proxy.
- Voice also accepts TCP on that port, for browsers and networks without UDP, such
  as Vanadium with its default settings. That needs a server that listens
  elsewhere, as behind a TLS proxy on the same machine. The server prints whether
  it works.
- A server with a tower or `--gateway-to` needs one more port, by default the
  next one: 8081 beside 8080.
- What people share has a port of its own, over UDP and TCP, by default the one after
  that: 8082 beside 8080. If it is closed, voice still works, and only sharing
  fails. `--video-port` changes it.
- The server prints the address where it expects voice. If that is not one that
  others can reach, as behind a router, pass `--voice-address IP`.
- `--voice-workers 4` uses more threads for hundreds of people in voice, and as
  many ports, counting up.
- `--direct-voice` turns the relay off for small private servers: people in voice
  then connect to each other, see each other's IP addresses, and must each allow
  that when connecting. Sharing is off there. This may need `--ice-server turn:HOST:3478,USER,PASSWORD`,
  which is untested.

- `--max-clients COUNT` limits how many can be connected to an open server.

## Packages and deployment

### Native release candidates

From a clean checkout at the current `origin/main`, choose an unused version
with a higher build number. For example:

```sh
just native-rc 0.1.0-rc.10
```

This signs `v0.1.0-rc.10` and six platform tags, then pushes all seven
to Forgejo in one transaction. The platform tags start the builds. The
version tag requests a GitHub prerelease once all seven public packages
are available. The private install catalog handles iPhone and iPad.
GitHub's Latest release and the stable download links stay unchanged.

If signing stops, rerun the command at the same commit. It verifies and
reuses existing local tags. Never move a published tag. After an uncertain
push, check the remote tags and CI runs before trying again.

### Unsigned CI builds

The worker runs `just ci PLATFORM` inside the toolchain from `.build.yaml`.
The checkout needs the `crates/video/libvpx` submodule.
The worker sets `CI=true`, `BUILD_PLATFORM`, `BUILD_VERSION`, `BUILD_NUMBER`,
`BUILD_REVISION` and an absolute `BUILD_OUTPUT_DIR`. Use a separate `target/`
cache per platform. The Arch toolchain needs a non-root user for `makepkg`.

For `BUILD_VERSION=0.1.0-rc.8` and `BUILD_NUMBER=8`, the output directory contains these files:

| Platform | Files | Package metadata |
| --- | --- | --- |
| `windows` | `beamspeak-windows-amd64-0.1.0-rc.8-8.zip`, `beamspeak-windows-arm64-0.1.0-rc.8-8.zip` | Numeric version `0.1.0.8` |
| `android` | `beamspeak-android-0.1.0-rc.8-8.apk` | Version name `0.1.0-rc.8`, code `1000008` |
| `debian` | `beamspeak_0.1.0~rc.8-8_amd64.deb`, `beamspeak_0.1.0~rc.8-8_arm64.deb` | Version `0.1.0~rc.8-8` |
| `arch` | `beamspeak-0.1.0rc.8-8-x86_64.pkg.tar.zst` | `pkgver=0.1.0rc.8`, `pkgrel=8` |
| `ios` | `beamspeak-ios-0.1.0-rc.8-8.xcarchive.zip` | Bundle version `8`, short version `0.1.0` |
| `macos` | `beamspeak-macos-0.1.0-rc.8-8.zip` | Bundle version `8`, short version `0.1.0` |

Use build numbers from 1 through 9999. Increase the number for each build of the same numeric version.
CI requires no credentials. A separate downstream step signs the Android APK with a BeamSpeak-specific key and handles Apple signatures.
Android rejects updates across different keys.

### Local packages and publication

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
- The Android app is signed with the release key that all rfhold apps share, and
  packaging refuses any other. Set `BEAMSPEAK_ANDROID_KEYSTORE` to its file and
  `BEAMSPEAK_ANDROID_KEYSTORE_PASSWORD`, and `BEAMSPEAK_ANDROID_KEY_ALIAS` and
  `BEAMSPEAK_ANDROID_KEY_PASSWORD` if they are needed. Android installs an update
  only if it has the same signature.
- The app for iPhones and iPads needs Xcode and XcodeGen, and is not signed: open the
  archive in Xcode, which signs and uploads it. It is not in the App Store yet.
  `apps/apple/scripts/test.sh` creates a temporary simulator, tests Keychain
  migration and the app with microphone access off, then removes the simulator.
  The simulator uses a local ad hoc signature.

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
```

The [server pipeline](.tekton/beamspeak-server.yaml) publishes one Linux image
for amd64 and arm64 with the browser client, servers and account service.
Homelab manages private deployments from `main` in `programs/beamspeak-server`.

Push a trusted signed commit to `main` to deploy the servers. Homelab
checks the private rollout before promoting that same image to production.
The commit must still be the tip of `main`. No native release is required.
Homelab copies the verified image to GHCR under the commit SHA and
checks a backup restore before updating `programs/beamspeak` by digest.
The server opens existing stores at startup. Channel shortcuts accumulate
as people open channels, without a separate migration command.
The BeamSpeak pipeline needs no GHCR or deployment credentials.

The two installations have independent accounts, stores and backups.
For older stores, follow [Upgrading from protocol 4](#upgrading-from-protocol-4) first.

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
- Private messages between people use Megolm. The account service distributes
  one-use public keys and vouches for devices. You trust it to identify them
  correctly. Removing a device does not erase keys it already received. A
  sending session lasts up to five minutes or 100 messages. The app keeps
  decryption keys for history on each device, encrypted separately from the
  signing key. This limits forward secrecy: someone with the archive and its
  secret, or access to an unlocked device, can read that history.
- Voice and speech captions are encrypted by the clients. The relay moves
  SFrame packets and sees their timing, size and source. It controls public
  channel access and proximity, so an operator can admit a listener. In a
  private call the clients also check who belongs to the conversation.
- What people share is encrypted the same way, with a new key for each share. Only
  those who watch get the key, and it changes when one of them stops. The relay sees
  who watches what, and the sizes of the pictures.
- Files say nothing true about themselves: name, type and size come from the sender.
  Open only those from people you trust.
- Private channels, contacts and quiet reading limit what other people see. The
  server still sees which channels you open. The account service knows your
  contacts, and which contacts you write to on which server.
- Your home server and account service see your IP address. Clients refuse
  voice on servers that would show it to others, unless you allow direct voice.
- A home server can read or change channel and agent text in a tunnel. It
  sees who visits which servers. Both it and the destination can withhold
  messages. Use servers and account services you trust.
- The 3D client reports its own position, so a modified one can listen anywhere
  in the tower.
- Browsers wrap the device keys with a non-extractable Web Crypto key in
  IndexedDB. The site that supplies the app can run code with access to them.
  Clearing site data can permanently remove access to old messages.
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
packaging/tests/encryption.sh     # after cargo build -p beamspeak-store
scripts/test-captions.sh SPEECH.wav    # needs Hex running
```

`cargo run -p beamspeak-desktop --example preview` draws the window with sample
content into `target/preview`, which helps when changing how it looks.

`cargo run --release -p beamspeak-relay --example load -- --help` measures how
many players the voice relay can take. With `--converge --players 100`, everyone
walks from 30 cells to one spot, reported second by second.
Add `--encrypted` to measure SFrame with keys already installed. For key
distribution and private text costs, run
`cargo test --release -p beamspeak-core --lib cost -- --ignored --nocapture`.
To check all 39,800 directions after 200 simultaneous logins over loopback,
run `cargo test --release -p beamspeak-server --test voice_keys -- --ignored --nocapture`.

After editing `proto/`, run `buf generate`.

### Local store review

For a rehearsal on one machine, build the web client and run the separate
review example from the repository root:

```sh
just web
cargo run --locked -p beamspeak-accounts --features review --example review
```

Open the printed browser address. Enter the printed server address and use
the code from the temporary file. Anyone with that code shares `@Reviewer`.
Use sample data only. Open the lobby and send `filtertest` to see the word filter.
Robin asks to be a contact within half a minute. Accept on the first page, then
open the conversation with Robin for an encrypted reply or a call. Robin
plays a brief tone every three seconds. Moderator receives reports. Both
test clients use synthetic audio. Some browsers, including Firefox, refuse
voice over loopback. Use the native client to hear the tone.

To try deletion, open the account page and confirm with `Reviewer`. The next
sign-in creates a new account. The service keeps its own issuer, accounts
and chat data in memory. Ctrl-C or expiry stops the whole exercise. The
default is one hour. Set `--seconds` after `--` for up to one day.
Clients can keep local data after the exercise, so use a separate profile.
To restart, run the same command with a fresh client profile. Each run
creates a new code, issuer and stores. Use the new browser and account addresses.
The example listens only on loopback. The normal account service never
accepts a review code.

To test the example after the build above, use:

```sh
cargo test --locked -p beamspeak-accounts --features review --lib --example review
bash -ec 'source scripts/virtual-audio.sh
node tests/browser/review.mjs'
```

## License

[Apache 2.0](LICENSE). The [fonts](crates/desktop/fonts/OFL.txt) and
[icons](crates/desktop/icons/LICENSE) come with licenses of their own.
