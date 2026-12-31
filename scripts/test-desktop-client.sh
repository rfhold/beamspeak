#!/usr/bin/env bash
# Drives the real desktop client without a screen. A probe sends a tone, the
# client plays it into a virtual sink whose monitor is the client's
# microphone, and the probe must hear its own tone come back.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build -q -p beamspeak-server -p beamspeak-native --bins --examples
cargo build -q -p beamspeak-desktop --features driver
source scripts/virtual-audio.sh

port=${PORT:-18795}
url="ws://127.0.0.1:$port"
work=$(mktemp -d)
cleanup() {
    kill $(jobs -p) 2>/dev/null || true
    wait 2>/dev/null || true
    rm -rf "$work"
    virtual_audio_cleanup
}
trap cleanup EXIT

target/debug/beamspeak-server "127.0.0.1:$port" >"$work/server.log" &
sleep 0.5
target/debug/examples/probe "$url" --hz 440 --seconds 12 >"$work/probe.log" &
probe=$!
sleep 1
# Listens while the window below plays the tone.
(sleep 2; exec target/debug/beamspeak-desktop --check-mic) >"$work/levels" &
levels=$!
# The first server does not exist, so leaving it is tested too.
env -u WAYLAND_DISPLAY -u DISPLAY GPUI_KIT_DRIVER=stdin timeout 30 \
    target/debug/beamspeak-desktop ws://127.0.0.1:1 --identity "$work/id.key" \
    >"$work/replies" 2>"$work/client.log" <<COMMANDS || {
wait 500
click id:disconnect
key ctrl-a
type $url
key enter
wait 1000
click id:channel-0
wait 500
type hello from the desktop
key enter
click id:voice
wait 5000
find id:mute
COMMANDS
    cat "$work/replies" "$work/client.log" >&2
    exit 1
}
wait "$probe"
wait "$levels"
grep -q "gate open" "$work/levels"
key=$(target/debug/beamspeak-desktop --identity "$work/id.key" --show-key)
[[ $key =~ ^[0-9a-f]{64}$ ]]
tail -n 1 "$work/replies"
grep '^chat' "$work/probe.log"
grep heard "$work/probe.log" | tail -n 8
grep -q '^chat .*: hello from the desktop$' "$work/probe.log"
grep heard "$work/probe.log" | grep -Eq "hz=4(3[5-9]|4[0-5])\."
reopen() {
    env -u WAYLAND_DISPLAY -u DISPLAY GPUI_KIT_DRIVER=stdin timeout 15 \
        target/debug/beamspeak-desktop --identity "$work/id.key"
}
reopen <<COMMANDS
wait 1500
find id:send
click id:disconnect
wait 500
find id:connect
COMMANDS
test ! -e "$work/id.key.room"
reopen <<COMMANDS
wait 500
find id:connect
COMMANDS
echo PASS
