#!/usr/bin/env bash
# Runs in the container. Use `just package debian`.
set -euo pipefail
umask 022
source "$(dirname -- "${BASH_SOURCE[0]}")/../common.sh"
cd -- "$root"
arch=$(dpkg --print-architecture)
cargo build --locked --release -p beamspeak-desktop -p beamspeak-spatial -p beamspeak-server -p beamspeak-accounts -p beamspeak-store
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT

# deb NAME DESCRIPTION EXTRA_DEPENDENCIES
deb() {
    local name=$1 stage="$work/$1" depends
    local file binaries=()
    for file in "$stage"/usr/bin/*; do
        [[ $(head -c 2 "$file") == '#!' ]] || binaries+=("$file")
    done
    strip --strip-unneeded "${binaries[@]}"
    mkdir -p "$work/debian" "$stage/DEBIAN"
    printf 'Source: beamspeak\n\nPackage: %s\nArchitecture: any\n' "$name" >"$work/debian/control"
    depends=$(cd "$work" && dpkg-shlibdeps -O $(printf -- '-e %s ' "${binaries[@]#"$work"/}"))
    cat >"$stage/DEBIAN/control" <<CONTROL
Package: $name
Version: $version-$release
Architecture: $arch
Maintainer: rfhold
Section: net
Priority: optional
Depends: ${depends#shlibs:Depends=}, $3
Description: $2
CONTROL
    dpkg-deb --root-owner-group --build "$stage" "$out/${name}_$version-${release}_$arch.deb"
}

binaries="$CARGO_TARGET_DIR/release"
install_client "$binaries" "$work/beamspeak"
deb beamspeak 'Text chat and voice, in a window or a 3D tower' 'libvulkan1, libxkbcommon-x11-0, libwayland-client0'
install_server "$binaries" "$work/beamspeak-server"
deb beamspeak-server 'Text chat and voice server, with its browser client and account service' ca-certificates
