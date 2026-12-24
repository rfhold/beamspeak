#!/usr/bin/env bash
# Plays the recording $1 to the microphone of the real desktop client, and
# prints the captions that another participant gets. Hex has to be running.
# Uses virtual sound devices.
set -euo pipefail
recording=$(realpath "${1:?usage: test-captions.sh SPEECH.wav [CLIENT OPTIONS]}")
shift
cd "$(dirname "$0")/.."
cargo build -q -p beamspeak-server -p beamspeak-native --bins --examples
cargo build -q -p beamspeak-desktop --features "driver${FEATURES:+ $FEATURES}"
source scripts/virtual-audio.sh

url="ws://127.0.0.1:${PORT:-18798}"
work=$(mktemp -d)
cleanup() {
    kill $(jobs -p) 2>/dev/null || true
    wait 2>/dev/null || true
    rm -rf "$work"
    virtual_audio_cleanup
}
trap cleanup EXIT

target/debug/beamspeak-server "${url#ws://}" >/dev/null 2>&1 &
sleep 0.5
target/debug/examples/probe "$url" --hz 0 --seconds 60 >"$work/probe.log" &
(
    sleep 5
    aplay -q -D default "$recording"
) &
printf 'wait 1500\nclick id:voice\nwait %s\n' "${WAIT:-18000}" |
    env -u WAYLAND_DISPLAY -u DISPLAY GPUI_KIT_DRIVER=stdin timeout 60 \
        target/debug/beamspeak-desktop "$url" --identity "$work/id.key" --captions "$@" \
        >"$work/replies" 2>"$work/client.log" || { cat "$work"/*.log >&2; exit 1; }
grep '^remark' "$work/probe.log" || { cat "$work"/*.log >&2; echo "no captions" >&2; exit 1; }
echo PASS
