#!/usr/bin/env bash
# Spins down and up with stand-ins for Pulumi and the machine.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build -q -p beamspeak-store -p beamspeak-server --bins
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work"/{bin,backups}
export WORK=$work PATH=$work/bin:$PWD/target/debug:$PATH BEAMSPEAK_STACK=test
export BEAMSPEAK_STORE_KEY=$work/store.key BEAMSPEAK_BACKUP_KEY=$work/backup.key
openssl rand -hex 32 >"$BEAMSPEAK_STORE_KEY"
openssl rand -hex 32 >"$BEAMSPEAK_BACKUP_KEY"
cat >"$work/bin/pulumi" <<'END'
#!/bin/sh
echo "pulumi $* ${BEAMSPEAK_RESTORE:-}" >>"$WORK/log"
case "$*" in
*ipv4s) printf '[\n  "192.0.2.1",\n  "192.0.2.2",\n  "192.0.2.3"\n]\n' ;;
*deployKey | *hostPublicKey) echo key ;;
*" up "*) exit "${ANSWER:-0}" ;;
esac
END
cat >"$work/bin/ssh" <<'END'
#!/bin/sh
for last; do :; done
echo "ssh $last" >>"$WORK/log"
case $last in
systemctl\ list-units*) echo "beamspeak-server@main.service loaded active running" ;;
"beamspeak-backup save") cat "$WORK/machine.tar" ;;
esac
END
chmod +x "$work"/bin/*
fail() { echo "$1" >&2; cat "$work/log" >&2; exit 1; }
# Whether the log has these in this order.
in_order() {
    local text
    text=$(<"$work/log")
    for part; do
        [[ $text == *"$part"* ]] || fail "missing or too early: $part"
        text=${text#*"$part"}
    done
}

# A store with something in it.
target/debug/beamspeak-server 127.0.0.1:18881 --store "$work/main.sqlite" --members >"$work/log" 2>&1 &
server=$!
for ((tries = 0; tries < 100; tries++)); do
    ! grep -q '^become the owner: ' "$work/log" || break
    sleep 0.1
done
kill "$server"
wait "$server" || true
rm "$work/log"
echo "main $work/main.sqlite" >"$work/stores"
BEAMSPEAK_STORES=$work/stores packaging/assets/beamspeak-backup save >"$work/machine.tar" 2>/dev/null

ANSWER=1 scripts/spin.sh down "$work/backups" >/dev/null 2>&1 && fail "it hides that nothing was deleted"
in_order "systemctl stop" "beamspeak-backup save" "running false" "state unprotect" " up " \
    "running true" "state protect" "systemctl start beamspeak-server@main.service"

rm -r "$work"/{log,backups/*}
scripts/spin.sh down "$work/backups" >/dev/null 2>&1 || fail "it does not spin down"
in_order "systemctl stop" "beamspeak-backup save" "running false" "state unprotect" " up "
! grep -q "systemctl start" "$work/log" || fail "it starts a machine that is gone"

rm "$work/log"
backup=$(echo "$work"/backups/*)
scripts/spin.sh up "$backup" >/dev/null 2>&1 || fail "it does not spin up"
in_order "running true" " up --stack test $backup"

rm "$work/log"
head -c 5000 "$backup" >"$work/machine.tar"
! scripts/spin.sh up "$work/machine.tar" 2>/dev/null || fail "it takes a broken backup"
[[ ! -e $work/log ]] || fail "it does something with a broken backup"
! scripts/spin.sh down "$work/backups" >/dev/null 2>&1 || fail "it goes on without a backup"
! grep -q " up \|unprotect" "$work/log" || fail "it deletes without a backup"
in_order "systemctl stop" "systemctl start"
echo PASS
