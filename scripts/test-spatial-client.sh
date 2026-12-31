#!/usr/bin/env bash
# Runs the real 3D client offscreen in a tower of four servers and saves a
# screenshot to $1. Further arguments go to the client. Audio goes to a
# virtual sink.
set -euo pipefail
cd "$(dirname "$0")/.."
out=${1:-target/spatial.png}
shift || true
cargo build -q -p beamspeak-server -p beamspeak-spatial -p beamspeak-native --bins --examples
source scripts/virtual-audio.sh
port=${PORT:-18791}
work=$(mktemp -d)
cleanup() {
    kill $(jobs -p) 2>/dev/null || true
    wait 2>/dev/null || true
    rm -rf "$work"
    virtual_audio_cleanup
}
trap cleanup EXIT

url() { echo "ws://127.0.0.1:$((port + $1))"; }
# Leave room for each server's gateway and video ports.
sed "s/:8080/:$port/; s/:8090/:$((port + 10))/; s/:8091/:$((port + 20))/; s/:8092/:$((port + 30))/" \
    crates/tower/examples/tower.json >"$work/tower.json"
target/debug/beamspeak-server "127.0.0.1:$port" --tower="$work/tower.json" 2>"$work/home.log" &
for neighbor in 10 20 30; do
    target/debug/beamspeak-server "127.0.0.1:$((port + neighbor))" 2>/dev/null &
done
sleep 0.5
probe() {
    local log=$1
    shift
    target/debug/examples/probe --seconds 60 "$@" >"$work/$log.log" 2>&1 &
}
# Someone in the tower, and people who only use the servers in it.
probe tower "$(url 0)" --channel tower --hz 0 --at 2,2 --utter "Welcome! The lift goes up from here."
probe workshop "$(url 10)" --hz 440 --greet "Is the build green again?"
probe workshop2 "$(url 10)" --hz 0
probe design "$(url 10)" --channel design --hz 0
probe arcade "$(url 20)" --hz 0
probe library "$(url 30)" --hz 0
sleep 1
# People greet whoever arrives, so that the picture shows them talking.
(
    sleep 7
    for channel in "0 tower" "10 lobby" "10 design"; do
        read -r server name <<<"$channel"
        timeout 60 target/debug/examples/probe "$(url "$server")" --channel "$name" --hz 0 \
            >/dev/null 2>&1 &
    done
    wait
) &
rm -f "$out"
timeout 90 target/debug/beamspeak-spatial "$(url 0)" --identity "$work/id.key" --voice \
    --screenshot "$out" "$@" 2>"$work/client.log" || { tail -n 30 "$work/client.log" >&2; exit 1; }
test -s "$out"
grep -E "ERROR|WARN" "$work/client.log" | grep -v wgpu | sort | uniq -c | head >&2 || true
# Beside the lift one meets the people of all floors nearby.
if [[ $# -eq 0 ]]; then
    for log in tower arcade library; do
        if ! grep -q "^joined" "$work/$log.log" || ! grep -qx "linked [1-9]" "$work/$log.log"; then
            cat "$work/$log.log" "$work/client.log" "$work/home.log" >&2
            echo "the client was not heard by $log" >&2
            exit 1
        fi
    done
fi
echo "PASS: $out"
