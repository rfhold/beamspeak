# BeamSpeak design

## Requirements

- Pseudonymous users with client keys, and configurable server trust in them.
- Low-latency voice, including proximity voice.
- Rust throughout; native Linux clients and a browser client.
- Desktop and browser look and work alike, with virtualized lists and Markdown.
- A Bevy 3D client, native and in browsers, in which servers are floors of a
  tower and channels are rooms. One hears the lobbies around the lift, and rooms
  near their door.
- Reaching servers through another one hides the user's IP address from them.
- Everyone connected to the same home server sees the same tower.
- Shared, exported voice helpers, including voice detection.
- Buf for every protobuf generation step. Generated code is tracked, so a
  checkout builds without Buf.
- Channels keep messages only if an owner says so, for as long as they say.
- End-to-end encryption for private text between people, voice and speech
  captions. Keep channel moderation and server-hosted agents working.
- Federation remains out of scope.

## Architecture

```text
desktop   spatial   web      spatial runs on either engine,
     \    /     \    /       and takes its rules from tower
     native   browser
          \   /
           core ---- voice       server
              \                   /
               ---- protocol ----
```

`core::Session` holds the rules a client follows. A driver
tells it what happened (`received`, `link_connected`, `tick`, `set_voice`),
then carries out the `Output`s it returns (`Send`, `Open`, `Answer`, `Close`,
`Chat`, `Keys`, `Media`). Only encrypted records go through `core::Archive`
to local storage. There are two drivers with the same
interface: `native::Engine` and `browser::Engine`.

`core::Client` combines the session on the home server with those on others,
always through it. The text clients open servers to look at, one at a time; the
3D client visits the channels around the user. It decides who is heard where, so
that someone met in several places is heard once.

`core::State` is the one description of what a user sees. Interfaces draw it
and keep nothing of their own except what is being typed and past chat.

What the interfaces should agree on is also in `core`: which messages share a
heading, the order of people, the wording of problems, and which Markdown and
links are allowed.

The desktop window has no network or sound code: it sends `Command`s into one
channel and draws the `Update`s that come out of another. `web::page` is
likewise only the page; `web::app` drives it.

The phone apps have native interfaces over one crate, `phone`, which runs
`native::Engine` and hands them a `Screen` to draw, already in the order and
wording of the other clients. UniFFI makes the Kotlin and Swift for it. The apps
lend it what only they can reach: microphone, speaker and speech recognition.
Signing in returns to them by an `io.beamspeak:` address. Another app could catch
the code in it, but the code works only with the key of the device that asked.

In `native`, everything that happens goes through one inbox to one loop, so
nothing about the session needs a lock. WebRTC shares the mixer with the
audio thread and the loop. Each link also holds its own frame keys and counters.

On the server, each connection is one task that logs in and then handles
requests in order. `Hub` holds the members of each scope.

## What is kept

`crates/store` keeps values by key, for the server and the account service. It
uses SQLCipher for public deployments. Plain SQLite and NATS JetStream remain
available for local development and the standby tests.

- **Every change names the revision it replaces**, so two writers cannot undo
  each other's work. Whoever loses reads again and retries.
- **What belongs together is one value**: the list of members, the layout, an
  account with its passkeys and devices. So no change can be half done.
  Passkeys, devices and recovery codes have keys of their own that only lead to
  the account.
- **A change is saved before anyone is told about it.**
- **Reads go to the leader of the NATS stream**, as its other copies can be
  behind.
- **Each message is a value of its own**, under its channel and a number. Numbers
  have no gaps, so a client can tell what it missed, and two servers cannot both
  use the same one. The first is the time in milliseconds, so that numbers do not
  repeat after everything was deleted.
- **A shorter limit rewrites old messages.** The channel is marked until that is
  done, so that it is finished after a crash.
- **Kept messages name their author** as they were called then, since they may be
  gone.
- **Private conversations are channels** whose name starts with `direct/`, and
  what mentions someone is in one that starts with `inbox/`. Only the server
  makes them, and it lets in only those whom they belong to. The same people
  always get the same one. What is said there reaches them wherever they are.
- **Each open conversation is a connection of its own**, through the server
  itself as if that were a neighbour. So a call can go on beside voice in the
  tower, although a participant has only one voice, and the relay needs no
  special case.
- **Clients name the conversation they write to**, never just "the one in view",
  so that private words cannot land in a channel.
- **An erased message leaves its number**, since numbers have no gaps. Everyone
  gets the empty message, and clients remove what they show under that number.
- **Deleted accounts are listed by the account service** once their last passes
  have run out, by their random ids alone. Each server asks for the list, erases
  what it has of them, and notes that this is done. So it also happens on servers
  that were away at the time.
- **Clients hide blocked people themselves**, as the server passes voice on
  without knowing who listens. The server only remembers the list, and keeps
  blocked people from beginning conversations.
- **What someone has read is kept by the server**, so it is the same on all their
  devices.
- **In the desktop and browser towers a call does not end voice nearby**:
  whoever stands next to someone on the phone hears them. The Android and
  Apple mobile apps turn off nearby voice for a private call. It stays off
  until the user joins voice again.
- **A channel shortcut belongs to the reader.** A server with storage keeps
  up to 100 names per user. It checks access each time it lists them.
  Only an owner can add a channel to the list that other members see.
- **A mention is a copy**, made only for people who could have read the original.
  At send time, the shorter of the inbox and conversation limits applies to
  encrypted copies. Once the copy expires, an empty entry keeps its number
  until the inbox limit so that older mentions stay reachable.
- **The files of earlier versions are only read**, once, into a new store.
- **A lease says who is active**, if the store is shared. Its holder stops a few
  seconds before anyone else can get it, and passes it on when asked to stop.
  Even if two were active, revisions and numbers keep them from overwriting each
  other.
- **A backup is another store**, encrypted under a separate key. The lease
  and the identifier of the current device key queues stay behind. A restored
  account service can only offer keys that devices publish after the restore.
  See [the conversion and recovery steps](README.md#encrypted-stores).
- **A standby does not listen**, so a proxy finds the active one by trying. It
  reads the store only once it is its turn, since members and layouts then stay in
  memory.
- **Clients notice silence**, after 15 seconds, and try each address of the name
  for 2. Scripts in browsers cannot see pings, so servers send a `Heartbeat`.

## Encryption between devices

The [protocol](proto/README.md) describes the wire format and version change.
The account service is the authority for account numbers, names and linked
devices. Clients get its public key over HTTPS. A malicious issuer could add
a device. There is no independent verification between people. A browser
also trusts the site supplying the app.

- **Device keys stay local.** Desktop credentials, Android Keystore, the Apple
  Keychain or Web Crypto protect a signing seed and a separate archive secret.
  Preserve the signing identity on upgrade. Check the protected copy before
  removing the old file or browser entry. A locked store stops startup.
- **Private text uses short Megolm sender sessions.** Each device publishes
  one-use HPKE public keys while online. The sender checks the account list
  and wraps a new session key for each available device. A signed envelope
  accompanies every message so any history page can be opened first. The
  server copies the envelope to a mentioned person's inbox. It learns their
  name but cannot search the message. If the user switches conversations
  during a send, the client keeps the connection until the server confirms
  delivery, refuses it or times out.
- **History requires keys.** The recipient saves the session key encrypted
  under its local archive secret before discarding the one-use private key.
  A private key can be needed for an unread message years later. The device
  keeps it encrypted until use or confirmation that it expired unused.
  Sessions for unretained conversations stay in memory. Retained session
  keys allow older messages to be read on that device. This limits forward
  secrecy: an exposed archive secret and archive can reveal retained history.
  Clearing the archive or linking a new device does not recover it.
- **The server needs some text.** Channels, typed bubbles, reports and
  conversations including an agent are readable by the server. A report
  discloses only the message selected and the reporter's explanation.
- **Audio keys change with listeners.** Each client checks the other devices'
  signed ephemeral keys, including account membership in a call. It sends new
  sender keys in batches over the signaling channel. When someone joins,
  existing listeners keep playing until the first frame with the new key.
  On departure, sending stops until fresh keys have been distributed.
  Audio uses SFrame over Opus, before WebRTC. Browsers run the same Rust code
  in a worker using encoded transforms. Missing keys or transforms prevent
  sending clear audio.
  Captions have their own key so people reading without audio can see them.

## Calls, sharing and files

- **Only a person can ring, and only contacts.** A call ends its ringing after 45
  seconds, on every device once one of them answers. The client ends it too, in case the
  server never says so.
- **Notifications come from the connected app.** Without a push service, a phone rings
  only while the app runs.
- **What people share has a WebRTC connection, thread and port of its own**, so that it
  cannot hold up voice. It always goes through the relay, also where voice does not.
- **Shares are VP9 in two sizes, encrypted with SFrame.** H.264 and AV1 did not play in any
  tried browser once whole frames were encrypted. The relay switches between the sizes at
  key frames, by what each viewer can receive.
- **Only those who chose to watch get the pictures and their key.** Each share has a key of
  its own, which changes when a viewer leaves. The sharer sees who watches.
- **A share ends with voice, but not with a lost connection.** If the user cannot come back,
  it ends at once, or the camera would stay on.
- **Each file has a random key inside its message.** So the server's folder is of no use
  alone. Files are not in the store or its backups, and go with their message.
- **Reports copy files**, since the message can go before an owner looks. The copies have a
  limit of their own, so that nobody fills the disk with reports.
- **Clients remove metadata before they encrypt.** They refuse a photo or video of a known
  kind that they cannot read, since nobody can say what is in it.
- **Pictures from others have a limit in pixels**, which is checked before decoding. A few
  bytes can claim to be a picture that no device has the memory for.

## Voice relay

`crates/relay` passes voice on, so that participants never connect to each other
or learn each other's IP address. The server uses it for channels. A game server
can also use it as a library: it says who may join, where everyone is, and who
is muted or blocked, and clients never report positions.

- **Relayed unless both sides agree otherwise.** The server must be started with
  `--direct-voice` and each user must allow it. So neither a malicious server nor
  another user can make a client reveal its address.
- **A server with a relay refuses signals between participants**, and clients
  ignore them, so even modified clients learn nothing.
- **People with a position and people without do not hear each other.** Otherwise
  leaving out one's position would be a way to listen from anywhere.
- **One connection per player with fixed voice slots.** Every 40 ms the relay
  gives the slots to the nearest people talking in the same room. Nothing is
  negotiated again as people move.
- **Packets name their speaker** in the CSRC field, as the game's own number for
  that player, so voice and name cannot get out of step.
- **Clients decode and mix voices.** The relay routes encrypted packets by
  speaker. It controls range and membership in a channel, so proximity is
  no guarantee of privacy.
- **Each time someone gets a slot, numbering continues without a gap**, or
  clients would take what they missed for lost packets.
- **Connections are recognized by ICE credentials, not address**, because ports
  get reused.

Next: moving between worlds. The game server will be Rust and can use the
library directly, so no protocol for positions is needed.

## The tower and its servers

- **The home server is the authority.** It keeps the layout and the lift's last
  ride as shared objects; clients work out from the ride's age where the lift
  is, so it needs no updates while moving.
- **The server hardly knows what a tower is.** It keeps objects without looking
  inside. Only `main.rs` does, to refuse broken layouts and to learn which
  servers it may connect to, and `mcp/bodies.rs`, to walk agents around. Another
  game can keep other objects.
- **The list of servers in the text clients is the tower's layout**, so there is
  one list to manage. Everyone connected gets it, not just people in the tower.
- **A server taken off the list loses its tunnels at once.**
- **Voice is on one server at a time**, not always the one in view. Interfaces get
  a second `State` for it, equal to the first in most cases.
- **Servers other than home open when the user first looks at them**, so nobody
  signs in or shows up anywhere without having asked to.
- **`crates/tower` has all rules and no graphics**: walls, seats, hearing, and
  which channels to visit. `spatial::world` applies them; its other modules only
  draw.
- **A visit is an ordinary login on the other server**, in a tunnel. These need
  no changes, and their users see just another participant, who is quieter while
  further away.
- **The home server's own channels are visited the same way**, so there is no
  special case for them.
- **Logins through a gateway name it**, so servers can refuse some. Those that
  limit who may join refuse all by default, since a gateway can act as its users.
- **Voice stays encrypted through the gateway.** While ICE checks several
  network paths, each reply goes back to the source of its transaction.
  A successful nomination selects the path for voice.
- **Speech recognition belongs in clients.** Native ones run a
  `native::Recognizer` on a thread of its own, which loses words rather than
  delaying voice. Hex is the default; `speech-model` is a build feature because
  it needs CMake. Each client transcribes only its own user. Web chat checks
  for an installed language and requires `processLocally` on the recognizer.
  Changing the capture session discards late results.
- **The 3D page is separate in browsers**, because it is 40 times the download
  of the other, and screen readers cannot see into it.

## Many servers, one set of users

A central service vouches for users with signed passes (`crates/pass`), which
servers check offline.

- **Passes last minutes and are renewed while connected.** Not renewing one is
  how to ban someone; servers disconnect users whose pass runs out.
- **Passes name the user's key and the servers**, and the user still proves the
  key, so neither a stolen pass nor a malicious server gets anyone in elsewhere.
- **Logins are bound to the address the client dialed.** Servers compare it with
  `--public-url`, or without one with the connection's own IP address. The HTTP
  `Host` header is not used, because a malicious server could set it.
- **An allowlisted key needs no pass.**

A server can also keep members of its own, whom its owners let in with invites
that work for a set number of people and expire. Open ones remember who was
removed since, or the client of a removed person would log in with one again. The list is a text file that the server rewrites; an
invite counts as used only once that is saved. The first owner comes from a
link in the log, as accounts do not exist before the service runs.

### Access and contacts

`crates/server/src/access.rs` keeps the rules of channels, their invites and who was
let in as one value, beside the list of members.

- **Readers are not shown.** `Hub` tells others only of those in voice or with a
  position. Utterances reach nobody else, so a call shows everyone who hears it.
- **Nobody enters a channel by logging in.** The server lists what a user may enter,
  and clients start on a page without a channel.
- **A guest is whoever was let into a channel without being a member.** So accepting
  such an invite is a single change. Guests get no layout, no list of members and
  no search.
- **Rights are checked when they are used.** An invite works only while its maker
  may invite. Each connection checks its scopes again after a change.
- **History begins at a number.** Whoever is let in reads from the next message on,
  in pages, live and through agents. Only owners can offer what came before.
- **Private channels are not rooms of the tower**, as everyone in the tower sees
  its layout.
- **The account service knows contacts, servers only see consent.** A consent is
  sealed for exact accounts and one server. It lasts three minutes, so ending a
  contact works on every server without telling them all.
- **Agents cannot get a consent.** A contact who writes to an agent lets it answer
  in that conversation.
- **Clients ask for news of contacts every 30 seconds.** What someone may do is
  decided at once by the service and the server.

### Accounts

`crates/accounts` uses passkeys. The separate `review` example has its own
issuer and two in-memory stores. A temporary code opens a shared test account
on loopback. The example uses the normal device approval, pass and key APIs.
The normal account router has no route for the review code.

- **Passkeys link device keys, and devices log in.** So the login, gateways and
  games stay as they were, and only one web page deals with passkeys. A pass
  names the account, which servers then take as the user.
- **A return address belongs to one device.** The native profile and browser
  storage keep the last home and text channel separate from recent servers.
  Leave clears that address. A fresh launch never uses it to start voice,
  direct connections to peers, a call or a share. An explicit destination
  takes priority. A network interruption within the same session preserves
  the user's voice choice.
- **Native clients leave signing in to the user's browser.** It returns a code to
  a port on 127.0.0.1. The service sends codes nowhere else but to its servers'
  own pages, and each works only for the key that asked. So sending someone a
  sign-in link gains nothing.
- **Asking for a pass needs no proof**, as passes are useless without the key.
  The answer also has the account's name, so whoever knows a device's public key,
  such as a server, can look that up.
- **Publishing and claiming keys require a device signature.** The service
  checks the issuer, account, time and nonce, and consumes keys once. This
  endpoint has its own per-account rate limit.
- **Clients check what servers ask for**: the service must have an `https`
  address, and its pass must name the server, or the server does not get it.
- **Names are unique and easy to type**, so that people can mention each other.
  Passes carry them. Accounts from before that keep their name if it was free and
  suitable; the others choose one when they next use their passkey, and get
  passes without a name until then.
- **A server says who admits its users before they log in**, so the browser client
  asks it on the first page. It asks the page's own server at once, and others
  only once the user has entered their address.
- **Nobody creates an account by a typing mistake.** The button says whether it
  signs in or creates an account, and changes that only without acting on it.
- **Passkeys belong to beamspeak.io**, the parent of all hosts, but only
  id.beamspeak.io can use them, because the service checks where they were used.

### Agents

`crates/server/src/mcp.rs` is the resource server, and
`crates/accounts/src/oauth.rs` the authorization server.

- **Requests stand for themselves**, as the protocol has no sessions. Only an
  agent that listens is in a channel, in `agents.rs`, which holds
  it for 30 seconds more so that getting a new token does not look like leaving.
- **Agents say things the way clients do**: both go through `talk.rs`.
- **They share the server's port**, told apart by the first line, so
  that the proxy and the firewall need nothing new. Connections for agents serve
  one request, or a proxy could send a WebSocket down one.
- **Access tokens are signed like passes**, for one server and 15 minutes, so
  servers check them without asking anyone.
- **Refresh tokens change with each use.** Using an old one again ends the
  agent's access, except within a minute, as answers can get lost.
- **Registered clients are not stored.** Their id is what they said, signed.
- **Documents of clients come only from public addresses**, over https and
  without redirects, or else anyone could have the service look around at home.
- **Agents are not told of their own messages**, or one could answer itself for
  ever. Two agents still can answer each other; only a limit slows that down.
- **In the tower, the server walks for them.** Agents name a goal, as they are
  too slow to steer. `crates/tower/src/route.rs` finds the way, and the same
  rules as for people keep them out of walls. To other clients they are people.
- **Events are for waking agents, resources for looking around.** `mcp/events.rs`
  only pushes, and a position among events is a time, so that one covers all
  private conversations.
- **Clients keep lists for a minute at most**, and look again when the server
  comes back, so new tools appear soon after an update.
- **They enter only their own server's places**, as their token is for one server.
- **Following and walking is not news, arriving is**, or a walk would wake an
  agent at every step.

Aliases are what users say they are called. They come from the client at each
login, so they need no accounts. If a user chose none, their client sends the name
of their account. Clients add digits of the key to those that
clash, and servers refuse invisible characters that would hide a clash.

## Deployment

Homelab manages four servers on beamspeak.io: `private`, `public`,
`thinktank` and `bool`. All need an account and an invite, and an invite to one is good for
that one only. They share a small machine with the account service. Each runs in
a separate container with its own data directory. Caddy
serves the browser client and passes on WebSockets on one domain, so an invite
link is all that a guest needs. DNS does not go through Cloudflare's proxy,
which would not carry voice. `private` and `bool` are gateways to `public` and
`thinktank` and never the reverse, as a gateway can act as its users.

## Decisions

- **Barriers in the tower are not what protects a server.** The server refuses
  those without access, and the clients of those inside send what they say to that
  server only. Before, the tower's channel got it too, and with it anyone near.
- **Voice falls back to TCP** on the port of the same number, as ICE allows, for
  networks and browsers without UDP. Vanadium is one by default. UDP is preferred
  wherever it works, since TCP delays everything after a lost packet.
- **The desktop client is drawn by GPUI Kit, the browser client is HTML.** GPUI
  can also draw in browsers, and did for a while, but as a canvas that screen
  readers cannot see into, with a 6 MB download and a WebGL2 requirement. The
  price is an interface written twice, so change `crates/desktop/src/theme.rs`
  and `crates/web/static/style.css` together.
- **The browser virtualizes the chat**, through `content-visibility`: every
  message is in the page, so searching and selecting work, but those out of
  view are not laid out or painted.
- **The browser client keeps itself on the device**, with a service worker that
  knows the hash of every file. It never mixes two versions, and uses a new one
  only when the user agrees, as that ends their call. The 3D client is fetched
  ahead of time only by those who have used it.
- **Messages never become HTML source.** The browser client creates each
  element itself, and a content security policy backs that up.
- **Markdown nested over 20 levels is shown as plain text**, because drawing it
  is recursive: one message could otherwise crash everyone in the channel.
- **Direct voice is a mesh.** Each participant connects to every other, which
  suits small channels.
- **The smaller participant id offers**, so two sides never offer at once.
  Descriptions are sent once ICE gathering ends, so there is no trickling.
- **A failed link is replaced, not repaired**, under a new id. News about an
  old link is recognized by its id and ignored.
- **Positions travel through the server** at up to 20 Hz; the newest wins.
- **The relay withholds voice that is out of range.** With direct voice the
  sender does, which is no boundary against modified clients. Positions come from
  clients, so a modified one can still claim to be elsewhere.
- **Proximity is volume and stereo panning**, without height or front/back.
- **Voice detection is by loudness**, so it cannot tell speech from noise.
- **Slow clients are disconnected** rather than buffered without limit.
- **WebRTC binds to real interfaces or to loopback, never both.** It may prefer
  loopback, which browsers refuse.
- **Opus is announced as `opus/48000/2`**, as browsers require, but is mono.

## Verified

On Linux with Rust 1.100, Buf 1.75, PipeWire 1.6 and Firefox 160.

| Behavior | Where |
| --- | --- |
| Client rules: calling, retrying, reconnecting | `crates/core/src/session.rs` |
| Login attacks (replayed, forged, passed on), allowlist, passes, scopes, floods, stuck clients | `crates/server/tests/server.rs` |
| Invites work for as many as they are for and survive restarts, aliases reach others, a full server | `crates/server/tests/server.rs`, `crates/server/src/members.rs` |
| Channel access: guests, private channels, who may invite, where history begins, taking access back | `crates/server/src/access.rs`, `crates/server/tests/server.rs`, `tests/browser/accounts.mjs`, `crates/desktop/tests/window.rs` |
| Contacts: asking, accepting, limits, consent for private text and calls, being found, online status | `crates/accounts/src/contacts.rs`, `crates/server/tests/server.rs`, `crates/core/src/client.rs`, `tests/browser/accounts.mjs` |
| Readers stay unseen | `crates/server/tests/server.rs`, `crates/server/src/hub.rs` |
| The store, alike on SQLite and three NATS servers | `scripts/test-nats.sh` |
| Encrypted import, separate backup key, restore and wrong-key failures | `packaging/tests/encryption.sh`, `crates/store/tests` |
| Device keys, encrypted history and offline delivery | `crates/accounts/src/keys.rs`, `crates/core/src/letters/tests.rs`, `tests/browser/accounts.mjs` |
| Voice and caption keys, replay handling, rotation and group costs | `crates/core/src/session/voice_keys/tests.rs`, `crates/media/src/tests.rs`, `crates/server/tests/voice_keys.rs`, `crates/relay/examples/load.rs` |
| No confirmed write is lost when the leading NATS server is killed | `scripts/test-failover.sh` |
| Kept messages: pages, limits, catching up, who may change what | `crates/server/src/history.rs`, `crates/server/tests/server.rs`, `crates/core/src/session.rs`, `tests/browser/accounts.mjs`, `crates/desktop/tests/window.rs` |
| Deleting messages, reports, blocking, refused words, and that nothing is left of deleted accounts | `crates/server/tests/server.rs`, `crates/accounts/src/store.rs`, `crates/core/src/client.rs`, `crates/desktop/tests/window.rs`, `tests/browser/accounts.mjs` |
| Private conversations and mentions: who may read them, and that they last | `crates/server/src/people.rs`, `crates/server/tests/server.rs` |
| Mentions stand out, mark other channels, and are completed while typing | `crates/core/src/session.rs`, `crates/desktop/tests/window.rs`, `tests/browser/accounts.mjs` |
| Private conversations: what is unread, calls, and the phone in 3D | `crates/server/tests/server.rs`, `crates/core/src/client.rs`, `crates/desktop/tests/window.rs`, `tests/browser/accounts.mjs` |
| Taking over from a killed server and NATS server, and from one that stops: reconnecting, voice, every message that was seen is kept once and in order | `scripts/test-standby.sh` |
| Backups: fetching, restoring onto NATS, refusing broken ones and stores in use | `scripts/test-backup.sh`, `crates/store/tests/store.rs` |
| An invite link and an alias in Firefox | `scripts/test-browser.sh` |
| Disposable review account, code expiry, device approval, synthetic call, reports, deletion and a fresh account | `crates/accounts/src/review.rs`, `crates/accounts/examples/review/tests.rs`, `tests/browser/review.mjs` |
| The browser client opens without a server, updates in the background and asks first | `tests/browser/update.mjs` |
| Accounts in Firefox with a pretend security key: web and native sign-in, several devices, signing out, recovery, removal, blocking | `tests/browser/accounts.mjs` |
| Agents: tokens, headers, versions, reading, writing, listening, who may read what | `crates/server/tests/server.rs`, `crates/server/src/mcp` |
| Agents in the tower: finding the way, the lift, following, hearing, leaving, losing access | `crates/tower/src/route.rs`, `crates/server/tests/server.rs`, `tests/browser/accounts.mjs` |
| Events: what they carry, who may have them, going on after a break | `crates/server/tests/server.rs`, `crates/server/src/mcp/events.rs` |
| Agents signing in: registering, consent with a passkey, codes, renewing, removal | `tests/browser/accounts.mjs`, `crates/accounts/src` |
| Calls that ring, muting, owners' rules, files and shares on the server | `crates/server/tests/server/media.rs` |
| Files: pieces, going on after a break, removing metadata, sizes of pictures | `crates/core/src/files`, `crates/native/src/files.rs`, `tests/browser/accounts.mjs` |
| Shares: keys, watchers, ending | `crates/core/src/session/voice_keys/tests.rs` |
| Relay for shares: only watchers, sizes, loss, a slow viewer, TCP, floods | `crates/relay/tests/video.rs` |
| Shares between browsers and the native client in Firefox and Chromium, and in 3D | `tests/browser/shares.mjs`, `tests/browser/screens.mjs` |
| Loss, reordering, jitter (simulated), mixing | `crates/voice` |
| Voice, mute, mesh, proximity, server restart over real WebRTC | `crates/native/tests/engine.rs` |
| Tower rules: walls, lift, seats, who hears whom, changing the layout | `crates/tower` |
| Visits: one voice per person, quieter with distance | `crates/core/src/client.rs` |
| Opening servers, voice staying behind, invites through home | `crates/core/src/client.rs`, `tests/browser/accounts.mjs`, `crates/desktop/tests/window.rs` |
| Changing the list of servers, and where the gateway leads | `crates/tower/src/layout.rs`, `crates/server/tests/server.rs` |
| Gateway: trust, limits, voice and text both ways | `crates/server/tests`, `crates/native/tests/engine.rs` |
| The tower in Firefox: voice through the home server, lift, walking to a room, owners dragging servers | `tests/browser/tower.mjs` |
| Captions: pauses, long speech, failures, and a change of channel or call while the device transcribes speech | `crates/native/src/captions.rs`, `crates/core/src/client.rs` |
| What the phone apps show and do: rooms, messages, voice both ways, captions, recent servers | `crates/phone/tests/app.rs` |
| The iPhone app: Keychain migration, chat, voice, messages above the keyboard, reports, blocks | `apps/apple/scripts/test.sh` |
| Recorded speech to captions, through the desktop client | `scripts/test-captions.sh` |
| Browser captions with a simulated local recognizer, including cancellation | `node tests/browser/captions.mjs` |
| The desktop window: buttons, keys, narrow sizes, hostile Markdown, 10,000 messages | `crates/desktop/tests/window.rs` |
| Desktop client with sound devices (virtual) | `scripts/test-desktop-client.sh` |
| Relay: walking, leaving, reconnecting, reused ports | `crates/relay/tests/relay.rs` |
| Relay with Firefox: right voice under the right id | `scripts/test-relay.sh` |
| No signals between participants, direct voice only if allowed | `crates/server/tests/server.rs`, `crates/core/src/session.rs` |
| Guests contact only their home server, and others only see that | `scripts/test-privacy.sh` |
| Native 3D client offscreen in a tower of four servers | `scripts/test-spatial-client.sh` |
| Browser voice with native and with another browser; hostile Markdown, 10,000 messages, control names, phone size | `scripts/test-browser.sh` |

## Open

- Never tested: separate machines, NAT and TURN, Safari, voice in Chromium, losing a
  sound device during a call, real conversations.
- Never tested: the system dialogs for choosing a screen on Linux, macOS and Windows, the
  camera on macOS, and anything on a real Windows. Cameras and screens of a real iPhone
  or Android phone, and the sound of a shared Android screen.
- Shares were tested on one machine. Many viewers, real networks and the load on the relay
  still need tests.
- Phones do not ring while the app is closed, as there is no push service yet.
- On Linux, the notification of a desktop call stays when the call ends.
- The relay and key exchange benchmarks use loopback, with the simulated
  players on the same machine. Real networks, packet loss and long runs need tests.
- Passkeys were tested only with a pretend security key in Firefox.
- Three machines were tested as containers on one computer, by killing and
  freezing them, with a stand-in for Let's Encrypt. So neither power loss, real
  networks nor Hetzner. Which address a browser tries, and for how long, is up
  to the browser.
- A message sent just as the server dies can be lost without a notice.
- Most account endpoints still need rate limits.
- No measurements of latency or capacity of the mesh.
- No independent security audit. In particular, the integration of the group
  protocol with device discovery, retention and revocation needs review.
- Android sign-in tests use a synthetic callback to the emulator. Test the
  system browser, passkeys, deletion, audio, captions and Bluetooth on a phone.
- On iPhone, test the passkey flow, account deletion, audio, captions and
  Bluetooth on a real device. Simulator tests use synthetic data and no microphone.
- Captions were tested with one 8 second recording, not with real microphones.
- Disconnecting waits for a speech model that is still loading.
- The relay limits voices by distance without knowing the tower's walls, so
  people behind them can take up slots.
- Voice to other servers must be at the IP address the home server connects to.
- Never tested: the 3D page on weak graphics hardware.
- Never tested: real touch screens (only a simulated finger in Firefox), input
  methods, real screen readers.
