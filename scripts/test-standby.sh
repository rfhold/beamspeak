#!/usr/bin/env bash
# Three servers share a store on three NATS servers, and one name. Kills the
# active one along with a NATS server, as if a machine died, and later has its
# successor stop in peace. Clients must find the next one by themselves.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ ${1:-} != inside ]]; then
    cargo build -q -p beamspeak-server -p beamspeak-accounts -p beamspeak-native --bins --examples
    exec unshare -rmn "$0" inside
fi

ip link set lo up
port=18870
export BEAMSPEAK_URL="ws://localhost:$port"
source scripts/nats-cluster.sh
logs=$nats_folder
servers=()
trap 'kill -9 "${servers[@]}" $(jobs -p) 2>/dev/null || true; stop_nats' EXIT
printf '127.0.0.1%s localhost\n' 1 2 3 >"$logs/hosts"
echo 'hosts: files' >"$logs/nsswitch"
echo 'multi on' >"$logs/host.conf"
mount --bind "$logs/hosts" /etc/hosts
mount --bind "$logs/nsswitch" /etc/nsswitch.conf
[[ ! -e /etc/host.conf ]] || mount --bind "$logs/host.conf" /etc/host.conf

owner=$(target/debug/examples/witness --key)
serve() {
    target/debug/beamspeak-server "127.0.0.1$1:$port" --public-url "$BEAMSPEAK_URL" \
        --store "$NATS_URLS/standby" --owner "$owner" >"$logs/server$1" 2>&1 &
    servers[$1]=$!
}
fail() { echo "$1" >&2; tail -n 20 "$logs"/server* "$logs/witness" "$logs/probe" >&2; exit 1; }
# Waits for one of the servers to serve, and prints which.
active() {
    local n tries
    for ((tries = 0; tries < 400; tries++)); do
        for n in "$@"; do
            if grep -q '^server: ' "$logs/server$n"; then echo "$n"; return; fi
        done
        sleep 0.1
    done
    return 1
}
serve 1
active 1 >/dev/null || fail "the first does not start"
serve 2
serve 3
target/debug/examples/witness 50 >"$logs/witness" 2>&1 &
witness=$!
target/debug/examples/probe "$BEAMSPEAK_URL" --hz 1000 --seconds 50 >"$logs/probe" 2>&1 &
sleep 8
grep -q 'standing by' "$logs/server2" && grep -q 'standing by' "$logs/server3" || fail "nobody stands by"

echo "killing server 1 and NATS 1"
kill -9 "${servers[1]}" "${nats_pids[1]}"
begin=$SECONDS
second=$(active 2 3) || fail "nobody takes over"
echo "server $second took over after about $((SECONDS - begin)) s"
third=$((5 - second))
sleep 8
echo "stopping server $second"
kill "${servers[second]}"
begin=$SECONDS
active "$third" >/dev/null || fail "nobody takes over again"
echo "server $third took over after about $((SECONDS - begin)) s"
wait "$witness" || fail "the witness is not content"
cat "$logs/witness"

# The account service takes turns in the same way.
accounts() {
    mkdir -p "$logs/accounts$1"
    cp "$logs/issuer.key" "$logs/accounts$1/"
    target/debug/beamspeak-accounts --data "$logs/accounts$1" --store "$NATS_URLS/accounts" \
        serve "127.0.0.1$1:18875" --url http://localhost:18875 --domain localhost --server "$BEAMSPEAK_URL" \
        >"$logs/server-accounts$1" 2>&1 &
    servers[1$1]=$!
}
target/debug/beamspeak-accounts --data "$logs" public-key >/dev/null
accounts 1
says() {
    local tries
    for ((tries = 0; tries < 400; tries++)); do
        ! grep -q "$2" "$logs/server-accounts$1" || return 0
        sleep 0.1
    done
    fail "account service $1 does not say: $2"
}
says 1 '^accounts: '
accounts 2
says 2 'standing by'
! grep -q '^accounts: ' "$logs/server-accounts2" || fail "two account services at once"
kill "${servers[11]}"
says 2 '^accounts: '
curl -fs -o /dev/null http://127.0.0.12:18875/ || fail "the account service does not answer"
echo "the account service passed on"

tail -n 6 "$logs/probe" | grep -Eq 'heard hz=4(3[5-9]|4[0-5])\.' || fail "no voice in the end"
echo PASS
