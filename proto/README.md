# BeamSpeak protocol, version 7

Clients and server exchange one `beamspeak.v1.Envelope` per binary WebSocket
message. Voice and video travel separately, over WebRTC. Use `wss` and `https` except
on loopback. Media and private text between people are always encrypted.
Upgrade clients, servers and the account service together. A server refuses
every other version, and there is no negotiation back.

## Login

1. The client sends `ClientHello` with its Ed25519 public key.
2. The server replies with `ServerHello`, containing a random challenge that is
   valid once, on this connection.
3. The client sends `AuthProof`, a signature over the payload documented in
   `protocol.proto`, the address it connected to, and a pass if it has one.
4. The server replies with `SessionReady`, or with `Error` and disconnects.

The signature covers the address the client connected to, and servers accept
only addresses of their own. So a malicious server that passes on another
server's challenge gets a signature that is worthless there. The client must
take the address from what it dialed, never from the server.

## Passes

A server can trust a central service instead of knowing every user. The service
signs a `Pass` that names a user's key, the servers it is for, and when it
expires; the server checks it without contacting the service. It works only
together with the login signature, so a stolen pass is useless.

Before it expires, the client sends a new one in `PassRenewal`. Otherwise the
server replies with the error `pass_expired` and disconnects. How clients get
passes is up to the service. If it is `beamspeak-accounts`, `ServerHello` names
its URL: clients post `{"key": HEX}` to `/api/pass` there and get
the pass, name, issuer key, count of available prekeys and a list of proofs,
or status 404 if the user has to sign in first. Each proof is a signed pass
for just one server. Use these proofs when communicating with other devices.

Pass expiry does not unlink a device. Discard an expired pass before the next
login. A linked device can request a fresh pass without a sign-in code.
Retry temporary failures, including timeouts, rate limits and server errors.
If the account service says the device is signed out, stop automatic login.

A pass can name an account, which then is the user, whatever their key.

The account service also accepts a hex protobuf `KeyRequest` at `/api/keys`.
The device signs `key_request_payload` including issuer, account, time, nonce,
and either the public keys to publish or accounts to look up. The JSON
`answer` is a hex `KeyAnswer`. `published` counts keys accepted from the
start of the batch. A lookup consumes one available public key per eligible
device except the requester. The client checks the exact set of accounts and
their handles. Clients get these answers directly from the account service.

## Invites and aliases

A server can keep its own list of members. Its owners, and whoever they allow with
`InvitePolicySet`, send `InviteCreate` and get an `Invite`, whose code someone else puts into `AuthProof`. That adds them to
the list. The code is spent once it has let in as many people as the owner asked
for. `InviteCancel` also spends it, and it expires by itself. `MemberRemove` takes
someone off the list and keeps them from using any earlier code again, and `MembersRequest` asks for a `MemberList`, with everyone
on it and all invites that still work. Names there are the last aliases people used.

`Profile` sets the alias that others see in `PresenceEvent`, which is sent again
when it changes. Send it before `Subscribe` to be known by it from the start.
Aliases are not unique, so clients must tell apart people who share one.

## Channels and access

After `SessionReady` the server sends a `ChannelList`: what the user may enter,
where they may invite, and whether they are a guest. It comes again after every
change. No login puts anyone into a scope. `invites` has the open ones that the
user made, unless they own the server. A channel is `granted` if the user can
enter it only because they were let in.

If a login of a guest names an invite that no longer works, they are let in all
the same. The `Error` follows the `ChannelList`, with the `request_id` 0.

`InviteCreate` with a `channel` makes an invite to that one, whose code begins
with `ch-`. Someone who is already logged in sends `InviteLook`, shows the
`InvitePreview`, and only then sends `InviteAccept`. A stranger puts the code into
`AuthProof` and gets the preview with the error `confirm_invite`. Once the user
agrees, their client logs in again with `accept_invite`.

`Channel.remembered` marks a personal shortcut. It grants no access and says
nothing about who else has opened that name. A client offers explicit creation
only when `ChannelList.can_create` is true. It sends `ChannelSet` with
`create_only` set, so a concurrent creation cannot replace another owner's
access rules. Older servers ignore unknown fields, so the capability check
matters. Opening a name never sends `ChannelSet`. When a new shortcut
displaces the oldest one, `ChannelList.evicted_shortcut` names it so
clients keep local messages and mentions. Revocation still clears them.

Owners change a channel with `ChannelSet`, read who has access with
`ChannelAccessRequest`, and take it back with `ChannelRevoke`. Anyone can give up
their own access the same way. `ChannelGone` says that the user is out of a scope.
Drop its live state, and do not subscribe again.

## Requests

The server answers every request with `Ack` or `Error`, echoing its
`request_id`. The exception is `SpatialUpdate`, which only gets errors. Events
have the `request_id` 0.

A scope is any name up to 128 bytes; clients use one per channel. After
`Subscribe`, the server reports with `PresenceEvent`, `VoiceEvent` and
`SpatialEvent` who can be seen there, and then every change. Only those in voice or
with a position can be seen. Nobody learns who else subscribed, and only those who
can be seen receive utterances. Text reaches those
present, and is gone unless the scope keeps it.

The server sends a `Heartbeat` every 5 seconds. A client that hears nothing for 15
should connect again, trying every address that the server's name has: another
machine may have taken over.

## Voice

`VoicePublish` announces that a participant is ready to talk. That ends their
voice in any other scope. `SessionReady.relayed_voices` tells how voice travels.

If it is not zero, everyone in voice connects to the server's relay:

1. The client sends an offer in an `RtcSignal` to nobody in particular. It has
   one audio section to send, and one to receive for each voice to hear at once,
   exactly `relayed_voices`. ICE candidates can be left out.
2. The server replies with an answer. A new offer replaces the connection, which
   otherwise lasts until `VoiceStop`, across scopes.
3. The only CSRC of each packet is the speaker's `voice_id` from `VoiceEvent`.
   Any section may carry any speaker.

Participants with a position hear others with one, if within the server's range.
Participants without a position hear each other. The server refuses signals
between participants.

If it is zero, any two participants in voice in the same scope connect directly,
which shows them each other's IP address. Clients must ask their user first.

1. The one with the smaller participant id (compared as bytes) sends an offer
   in an `RtcSignal`. The other replies with an answer.
2. Both send their description only after gathering ICE candidates, which are
   part of it. Clients ignore separate `IceCandidate` signals.
3. A new offer replaces the connection.

Voice is Opus, announced as `opus/48000/2`. Encrypt each encoded frame with
SFrame (RFC 9605, AES-256-GCM) before WebRTC. The key ID is the sender's
`SessionReady.voice_id`. The native relay receiver checks it against the CSRC.
Never play a frame without an authenticated decryption.

On joining a scope, advertise a signed `VoiceKey` with an ephemeral X25519
public key. Verify the device against the scoped account proof or, for a
server without accounts, the member's public key. In calls also check the
participant list against the conversation ID. Send `MediaSecrets` by HPKE
in signed `VoiceShare` messages, individually or in `VoiceShares` batches
of up to 16. Accept only increasing epochs for that peer and exchange.
Generate a fresh sender key on membership or link changes. An audio key
goes only to devices in voice. A separate caption key goes to readers.
See `crates/core/src/session/voice_keys.rs` for the signed fields and
`crates/media` for the frame format and replay window.

## Sharing

Someone in voice offers a screen, a window or a camera with `SharePublish`, and ends
it with `ShareStop`. Leaving voice ends it too. A scope can have four shares, and one
person two. `Allowances.share` says whether the user may share here. `ShareEvent`
reports each share with its `video_id`.

Shares have a second WebRTC connection, whose `RtcSignal`s have `video` set. Its offer
always has the same sections, so that nothing is negotiated again:

1. For place 0 and then 1, to send: the full video, the small one and the sound.
2. For each of four shares, to receive: a video and a sound.

`SharePublish.place` says which of the places carries the share. The only CSRC of each
packet is the `video_id`. A receiving section can change to another share or size, at a
key frame.

Nothing of a share arrives before `ShareWatch` asks for it, in one of two sizes. One
with `SHARE_SIZE_UNSPECIFIED` ends that. `ShareWatchers` tells the one who shares who
watches, after every change.

Video is VP9. The sender encrypts each encoded frame as a whole with SFrame, before it
becomes packets, and the sound in the same way. Both use the same key and counter, and
the `video_id` as the key ID. The key goes only to those in `ShareWatchers`, in a
`VoiceShare` whose `video_id` is set and whose `MediaSecrets` have only `video`.
Generate a new one when someone stops watching. Ask for a key frame after receiving a
key, as the frame before it could not be read.

The relay reads the VP9 payload descriptor, which is not encrypted, to find key frames.

## Positions

Meters in a right-handed space with +Y up and -Z forward. `sequence` must
increase; older updates are dropped.
`on_phone` says that someone is looking at their phone, so that others can show
them that way.

Without a position there is still `VoicePublish.volume`, for someone whose
client knows how far away they are. Everyone else plays them that loud.
`VoicePublish.muted` tells others that the microphone is off. Publish the same
stream again to change either.

## Other servers

A server can carry connections to others it lists, so that these do not see
where users come from.

1. The client sends `GatewayOpen` with the other server's address and a tunnel
   number of its choice, then its messages to that server as `GatewayData`. The
   replies come back the same way. `GatewayClose` ends it, from either side.
2. Inside, it logs in as usual. Its signature covers the address of the other
   server and that of the gateway, so neither can be exchanged. The other
   server decides whether to accept logins from that gateway.
3. In answers to WebRTC offers the gateway replaces the other server's address
   with its own, and forwards the packets. The gateway sees the control
   messages in the tunnel. Private text and media remain encrypted.

## Utterances

`UtterancePublish` is for what people say in passing, whether typed or
recognized by their client from speech. It reaches those in range, or everyone
in the scope without positions. Sending the same `utterance_id` again replaces
the text, as when recognition improves. Clients show it for a few seconds.
Speech uses a signed `SealedCaption` with an increasing sequence number and
XChaCha20-Poly1305 ciphertext. Typed bubbles use `text` and reach agents too.

## Objects

A scope can have objects that everyone in it sees alike, such as a lift. The
server keeps the latest value of each and does not look inside. `ObjectPublish`
changes one, and `ObjectEvent` reports it, along with its age and whether the
receiver may change it. The server decides which objects exist, and may show
some to everyone who is logged in, whatever their scopes.

## Messages that are kept

A server with a store tells everyone who enters a scope, with `KeepEvent`,
whether it keeps messages there and for how long. Owners change that with
`KeepPublish`.

Messages that are kept have a `number`. Within a scope it only ever grows, so a
client that was away asks for what came `after` the last one it has, with
`HistoryRequest`, until `History` says that there is no more. For older messages
it asks for those `before` the first one it has. `KeepEvent` comes before any
`TextEvent` with a number, so a client can tell from `newest` whether it missed
something. The same message may come both ways and is told by its number.

`UtteranceEvent`s are never kept.

## Contacts

Clients post a hex `ContactRequest` to `/api/contacts` at the account service,
signed like a `KeyRequest`. The `ContactAnswer` has the current lists: contacts,
requests in both directions and blocked accounts. Two accounts are contacts once
each accepted the other. The service does not say whether a request was declined
or came from someone who is blocked.

For a private conversation, ask for a `Consent` with its accounts and the
address of the server. The service seals one only if every two of them are
contacts. It is valid for three minutes and for that server only. Send it in
`DirectOpen`, and a new one in `DirectConsent` before it expires. Without one the
server refuses text and voice there with `contact_required`. It gives the same
answer for a handle that it does not know. Reading earlier messages needs no
consent, and neither do the agents of one account among themselves.

`ContactEnd` tells a server at once that the sender no longer accepts someone. It
ends their calls there and refuses consents issued before. Other servers follow
when the last consent expires. Agents that take part can still write in the
conversation until the server hears from an app of either person, for at most 30
days. The account service also gives out no device keys
for accounts that are not contacts.

`Discoverable` lets others find the sender with `PeopleSearch` on this server. It is
off until they turn it on.

## Calls

`CallRing` has the devices of everyone else in a private conversation ring. The sender
has to be in voice there first. Each device gets a `CallEvent`, which names the caller
and says when it stops. Answering means joining voice there, and `CallDecline` declines.
All devices of that person then get the new state. The caller learns that someone
declined or did not answer. A call that rings when a device connects comes after the
`DirectList`.

If nobody answers, the server adds a `TextEvent` with `missed_call` to the conversation.
Calls need the same consent as text. Agents neither ring nor are rung.

`Mute` turns the notifications of a scope off or on, and `MuteList` has all that are off.
Clients decide themselves what to notify of. Nothing else depends on it.

## Files

`Allowances` says whether the user may send files, and how large they may be. Owners read
and change the rules of the server with `ServerRulesRequest` and `ServerRules`.

1. Choose a random `id` and `key` for each file. Split it into pieces of 65,520 bytes. An
   empty file has one empty piece.
2. Encrypt each piece with ChaCha20-Poly1305. The nonce is three zero bytes, the number of
   the piece as eight bytes, big-endian, and a last byte that is 1 for the last piece and
   otherwise 0.
3. Send `FileStart` with the encrypted size. `FileState` says how many bytes the server
   has already, so uploads go on after a break. Send `FileData` from there, in order.
4. Send the message. In a scope that the server can read, `TextPublish.files` has the
   `Attachment`s. In a `SealedText` they are in the encrypted `Letter`, `format` is 1, and
   `files` has only the ids of the files and previews.

`FileRequest` asks for a piece of a file whose message the user may read. The server
deletes files with their message, and uploads without one after an hour. `FileDrop`
deletes such an upload at once.

Everything in an `Attachment` comes from the sender. Check the size, never use the name as
a path, and draw only formats that cannot run code. Remove metadata from photos before
sending them.

## Private conversations

`DirectOpen` names people by handle and is answered with a `Direct`. Its `scope`
is used like a channel: subscribe to it, write there and talk there. Nobody else
can enter it.

- Messages reach everyone in it wherever they are. So do `DirectRead`, for one's
  other devices, and `DirectCall`, which says who is in voice there.
- `DirectsRequest` lists the conversations. One is unread if `newest` is greater
  than `read`.
- A participant has one voice. For a call beside voice elsewhere, open a second
  connection with `GatewayOpen` and the server's own address.

For a conversation between people, wait for `KeepEvent` before sending
`SealedText`. Set `archive_until_ms` to zero for messages kept only in
memory, the maximum unsigned 64-bit value for indefinite retention, or a
time covering the full retention period. A `keep_changed` error means the
message was refused. Use the new policy and a fresh session before retrying.
Each sender starts a Megolm session (version 1, using vodozemac) for
at most five minutes or 100 messages. Each envelope repeats the session key
wrapped for each recipient device with HPKE (X25519, HKDF-SHA256,
ChaCha20-Poly1305). An Ed25519 signature binds the envelope to the destination
server, conversation, device, proof, timestamp, mentions and key expiry.
See `crates/core/src/letters.rs` for the exact encoding. The server can route
mentions and copy sealed events without opening them. A `Report` may contain
the selected text. Agent conversations use `text` because the agent runs on
the server. Older stored messages remain readable as unencrypted history.

## Unused so far

`WakeAddress`, `Wake`, `WakeNews` and the `Push` messages are for waking phones through
Apple and Google. No server or client uses them yet.

`capabilities` and `kinds` are reserved for extensions and currently ignored.
