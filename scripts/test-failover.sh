#!/usr/bin/env bash
# Kills the NATS server that leads the stream while values are being written.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build -q -p beamspeak-store --example hammer
source scripts/nats-cluster.sh
trap stop_nats EXIT
target/debug/examples/hammer "$NATS_URLS" >"$nats_folder/hammer" 2>&1 &
hammer=$!
sleep 6
leader=$(curl -fsS 'http://127.0.0.1:18221/jsz?streams=true' |
    python3 -c 'import json,sys; s=[t for a in json.load(sys.stdin)["account_details"] for t in a["stream_detail"]]; print(next(t["cluster"]["leader"] for t in s if t["name"]=="KV_hammer"))')
echo "killing the leader, $leader"
kill -9 "${nats_pids[${leader#n}]}"
wait "$hammer" || { cat "$nats_folder/hammer"; exit 1; }
cat "$nats_folder/hammer"
