#!/usr/bin/env bash
set -euo pipefail
umask 022
source "$(dirname -- "${BASH_SOURCE[0]}")/common.sh"
cd -- "$root"
mkdir -p "$out"

case "${1:-}" in
    arch)
        need makepkg cargo
        cargo build --locked --release -p beamspeak-desktop -p beamspeak-spatial
        work=$(mktemp -d "$out/.arch.XXXXXX")
        trap 'rm -rf -- "$work"' EXIT
        install_client target/release "$work/stage"
        cp packaging/arch/PKGBUILD "$work/"
        cd "$work"
        BEAMSPEAK_VERSION=$version BEAMSPEAK_RELEASE=$release BEAMSPEAK_STAGE="$work/stage" \
            BUILDDIR="$work" PKGDEST="$out" SRCDEST="$work" LOGDEST="$work" PKGEXT=.pkg.tar.zst \
            makepkg --force --nocolor --nosign ;;
    debian)
        # In a container, so that it links to the libraries of Debian 13.
        need docker
        [[ -f target/web/index.html ]] || die "run just web first, as the server package has the browser client"
        docker build -q -t beamspeak-debian packaging/debian >/dev/null
        mkdir -p target/debian/cargo
        # So that the files belong to whoever runs this. Rootless Docker already
        # turns root into them.
        user=$(id -u):$(id -g)
        [[ $(docker info --format '{{.SecurityOptions}}') != *name=rootless* ]] || user=0:0
        docker run --rm --user "$user" -v "$root:/src" -w /src \
            -e HOME=/tmp -e CARGO_HOME=/src/target/debian/cargo \
            -e CARGO_TARGET_DIR=/src/target/debian/target \
            beamspeak-debian packaging/debian/build.sh ;;
    macos) die "there is no macOS package yet" ;;
    *) die "usage: just package arch|debian|macos" ;;
esac
ls -1 "$out"
