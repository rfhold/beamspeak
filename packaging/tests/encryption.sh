#!/bin/sh
# Run after cargo build -p beamspeak-store.
set -eu
umask 077
cd "$(dirname "$0")/../.."
export PATH="${CARGO_TARGET_DIR:-$PWD/target}/debug:$PWD/packaging/assets:$PATH"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export BEAMSPEAK_STORES="$work/stores"
unset BEAMSPEAK_BACKUP_KEY BEAMSPEAK_STORE_KEY
reject() {
    if "$@" >"$work/out" 2>"$work/error"; then
        echo "unexpected success: $*" >&2
        exit 1
    fi
}
old=$work/old.sqlite
live=$work/live.sqlite
restored=$work/restored.sqlite
python3 - "$old" <<'PY'
import sqlite3,sys
with sqlite3.connect(sys.argv[1]) as db:
    db.executescript("""
        CREATE TABLE revisions(last INTEGER PRIMARY KEY AUTOINCREMENT);
        INSERT INTO revisions VALUES(999);
        CREATE TABLE entries(key TEXT PRIMARY KEY,value BLOB,revision INTEGER,expires INTEGER);
        INSERT INTO entries VALUES('message',CAST('private-backup-marker' AS BLOB),700,NULL);
    """)
PY
echo "main $old" >"$work/stores"
beamspeak-backup save >"$work/plain.tar"
echo "main $work/dev.sqlite" >"$work/stores"
beamspeak-backup restore <"$work/plain.tar"
beamspeak-backup check
sha256sum "$old" >"$work/original"
reject beamspeak-store --import-plaintext "$old" "$live"
export BEAMSPEAK_STORE_KEY=$work/store.key BEAMSPEAK_BACKUP_KEY=$work/backup.key
reject beamspeak-store --import-plaintext "$old" "$live"
echo invalid >"$BEAMSPEAK_STORE_KEY"
reject beamspeak-store --import-plaintext "$old" "$live"
openssl rand -hex 32 >"$BEAMSPEAK_STORE_KEY"
openssl rand -hex 32 >"$BEAMSPEAK_BACKUP_KEY"
reject beamspeak-store "$old"
reject beamspeak-store --import-plaintext "$old" "$old"
beamspeak-store --import-plaintext "$old" "$live"
reject beamspeak-store --import-plaintext "$old" "$live"
sha256sum -c "$work/original"
echo "main $live" >"$work/stores"
beamspeak-backup check
reject env BEAMSPEAK_STORE_KEY="$work/missing" beamspeak-backup check
reject env BEAMSPEAK_STORE_KEY="$work/backup.key" beamspeak-backup check
reject env BEAMSPEAK_BACKUP_KEY="$work/missing" beamspeak-backup save
beamspeak-backup save >"$work/copy.tar"
reject env -u BEAMSPEAK_BACKUP_KEY beamspeak-backup save
tr 'a-f' 'A-F' <"$work/store.key" | tr -d '\n' >"$work/duplicate.key"
reject env BEAMSPEAK_BACKUP_KEY="$work/duplicate.key" beamspeak-backup save
echo "main $restored" >"$work/stores"
reject beamspeak-backup restore <"$work/plain.tar"
head -c 1024 "$work/copy.tar" >"$work/truncated.tar"
reject beamspeak-backup restore <"$work/truncated.tar"
reject env BEAMSPEAK_BACKUP_KEY="$work/missing" beamspeak-backup restore <"$work/copy.tar"
reject env BEAMSPEAK_BACKUP_KEY="$work/store.key" beamspeak-backup restore <"$work/copy.tar"
reject env -u BEAMSPEAK_STORE_KEY beamspeak-backup restore <"$work/copy.tar"
test ! -e "$restored"
beamspeak-backup restore <"$work/copy.tar"
beamspeak-backup restore <"$work/copy.tar"
beamspeak-backup check
beamspeak-store "$live" "$restored"
reject env -u BEAMSPEAK_BACKUP_KEY beamspeak-backup restore <"$work/copy.tar"
for file in "$live" "$restored" "$work/copy.tar"; do
    if grep -aFq -e private-backup-marker -e 'SQLite format 3' -f "$work/store.key" -f "$work/backup.key" "$file"; then
        echo "plaintext in $file" >&2
        exit 1
    fi
done
echo PASS
