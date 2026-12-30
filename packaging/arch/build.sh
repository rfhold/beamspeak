#!/usr/bin/env bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/../common.sh"
cd "$root"
if [[ $1 == ci ]]; then ci_identity; else release_identity; fi
work=$2
need makepkg cargo
cargo build --locked --release -p beamspeak-desktop -p beamspeak-spatial
install_client "${CARGO_TARGET_DIR:-target}/release" "$work/stage"
cp packaging/arch/PKGBUILD "$work/"
cd "$work"
runner=()
if [[ $1 == ci && $EUID == 0 ]]; then
    destination=$work/$3
    temp=$(mktemp -d)
    trap 'rm -rf "$temp"' EXIT
    cp -a stage PKGBUILD "$temp/"
    cd "$temp"
    work=$temp
    chown -R builder:builder "$work"
    runner=(runuser -u builder --)
fi
BEAMSPEAK_VERSION=$release_version BEAMSPEAK_BUILD=$release_build BEAMSPEAK_STAGE="$work/stage" \
    BUILDDIR="$work" PKGDEST="$work" SRCDEST="$work" LOGDEST="$work" PKGEXT=.pkg.tar.zst \
    "${runner[@]}" makepkg --force --nocolor --nosign >&2
if [[ ${#runner[@]} != 0 ]]; then install -m 0644 "$work/$3" "$destination"; fi
