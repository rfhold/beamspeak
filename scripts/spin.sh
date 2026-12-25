#!/usr/bin/env bash
# spin.sh down FOLDER  stops the servers, puts a last backup into FOLDER, checks
#                      that it can be restored, and deletes the machine
# spin.sh up BACKUP    makes the machine again with what is in BACKUP, or with
#                      nothing if that is "none"
#
# The address, DNS records and keys stay, so links and accounts keep working.
# Pulumi shows what it will do and asks first. Without a yes, the servers go on.
set -euo pipefail
umask 077
[[ $# == 2 && $1 =~ ^(up|down)$ ]] || { sed -n '2,8s/^# \{0,1\}//p' "$0" >&2; exit 1; }
place=$2
[[ $place == none ]] || place=$(realpath -e -- "$place")
cd "$(dirname "$0")/.."
stack=${BEAMSPEAK_STACK:-prod}
machine="urn:pulumi:$stack::beamspeak::hcloud:index/server:Server::beamspeak"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
pulumi() { command pulumi --cwd infra/pulumi "$@"; }

# Restores a backup into a folder of its own, to see that it works.
try_out() {
    cargo build -q -p beamspeak-store --bins
    tar -tf "$1" | sed -n 's/\.sqlite$//p' | while read -r name; do
        echo "$name $work/tried/$name.sqlite"
    done >"$work/stores"
    [[ -s $work/stores ]]
    PATH=$PWD/target/debug:$PATH BEAMSPEAK_STORES=$work/stores packaging/assets/beamspeak-backup restore <"$1"
}

if [[ $1 == up ]]; then
    if [[ $place != none ]]; then
        try_out "$place"
    fi
    pulumi config set --stack "$stack" running true
    BEAMSPEAK_RESTORE=$place pulumi up --stack "$stack"
    exit
fi

[[ -d $place ]] || { echo "not a folder: $place" >&2; exit 1; }
host=$(pulumi stack output --stack "$stack" ipv4)
pulumi stack output --stack "$stack" --show-secrets deployKey >"$work/key"
host_key=$(pulumi stack output --stack "$stack" hostPublicKey)
echo "$host $host_key" >"$work/known_hosts"
cat >"$work/ssh" <<END
Host *
    User root
    IdentityFile "$work/key"
    IdentitiesOnly yes
    UserKnownHostsFile "$work/known_hosts"
    StrictHostKeyChecking yes
END
export SSH_CONFIG=$work/ssh
remote() { ssh -F "$SSH_CONFIG" -o BatchMode=yes "$host" "$@"; }
units=$(remote "systemctl list-units --plain --no-legend 'beamspeak-*.service'" | awk '{ printf "%s ", $1 }')
[[ -n $units ]] || { echo "no servers run there" >&2; exit 1; }

go_on() {
    status=$?
    trap - EXIT
    if ((status != 0)); then
        echo "starting the servers again" >&2
        pulumi config set --stack "$stack" running true || true
        pulumi state protect --yes --stack "$stack" "$machine" || true
        remote "systemctl start $units" || echo "that failed; is the machine still there?" >&2
    fi
    rm -rf "$work"
    exit "$status"
}
trap go_on EXIT
trap 'exit 1' INT TERM
# So that nothing happens after the backup.
remote "systemctl stop $units"
backup=$(scripts/fetch-backup.sh "$host" "$place" 36500)
try_out "$backup"
pulumi config set --stack "$stack" running false
pulumi state unprotect --yes --stack "$stack" "$machine"
pulumi up --stack "$stack"
echo "Bring it back with: scripts/spin.sh up $backup"
