#!/usr/bin/env bash
# Moves a server from a SQLite file to NATS by way of a fetched backup.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build -q -p beamspeak-server -p beamspeak-store --bins
source scripts/nats-cluster.sh
server=
trap '[[ -z $server ]] || kill "$server" 2>/dev/null || true; stop_nats' EXIT
work=$nats_folder/work
mkdir -p "$work"/{bin,backups}
ln -s "$PWD/target/debug/beamspeak-store" "$PWD/packaging/assets/beamspeak-backup" "$work/bin/"
# Stands in for the other machine.
printf '#!/bin/sh\nexec beamspeak-backup save\n' >"$work/bin/ssh"
chmod +x "$work/bin/ssh"
export PATH=$work/bin:$PATH BEAMSPEAK_STORES=$work/stores
fail() { echo "$1" >&2; tail -n 20 "$work"/*.log >&2; exit 1; }
# Every key and value in a file.
content() {
    python3 -c 'import sqlite3, sys
for row in sqlite3.connect(sys.argv[1]).execute("SELECT key, value FROM entries ORDER BY key"): print(row)' "$1"
}
# start LOG PLACE
start() {
    target/debug/beamspeak-server 127.0.0.1:18880 --store "$2" --members >"$work/$1.log" 2>&1 &
    server=$!
    for ((tries = 0; tries < 300; tries++)); do
        ! grep -q '^become the owner: ' "$work/$1.log" || return 0
        sleep 0.1
    done
    fail "the server does not start"
}
stop() { kill "$server"; wait "$server" || true; server=; }

start old "$work/old.sqlite"
echo "main $work/old.sqlite" >"$BEAMSPEAK_STORES"
# While the server runs.
touch -d '40 days ago' "$work/backups/beamspeak-old.tar"
backup=$(scripts/fetch-backup.sh somewhere "$work/backups" 2>"$work/fetch.log") || fail "no backup"
[[ ! -e $work/backups/beamspeak-old.tar ]] || fail "old backups stay"
stop

echo "main $NATS_URLS/restored" >"$BEAMSPEAK_STORES"
head -c 20000 "$backup" >"$work/broken.tar"
! beamspeak-backup restore <"$work/broken.tar" 2>/dev/null || fail "it takes a broken backup"
beamspeak-backup restore <"$backup"
beamspeak-backup restore <"$backup" || fail "it cannot finish what was interrupted"
beamspeak-backup check || fail "it sees nothing"
beamspeak-store "$NATS_URLS/restored" "$work/again.sqlite"
tar -xf "$backup" -C "$work" main.sqlite
before=$(content "$work/main.sqlite")
[[ $before == *member* && $(content "$work/again.sqlite") == "$before" ]] || fail "something changed on the way"
start new "$NATS_URLS/restored"
stop
! beamspeak-backup restore <"$backup" 2>/dev/null || fail "it overwrites a store"
echo "main $NATS_URLS/nothing" >"$BEAMSPEAK_STORES"
! beamspeak-backup check 2>/dev/null || fail "it sees something"

echo "main $work/missing.sqlite" >"$BEAMSPEAK_STORES"
! scripts/fetch-backup.sh somewhere "$work/backups" 2>/dev/null || fail "it accepts a failed backup"
[[ $(ls -A "$work/backups") == "${backup##*/}" ]] || fail "a failed backup leaves something behind"
echo PASS
