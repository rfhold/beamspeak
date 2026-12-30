#!/usr/bin/env bash
# build.sh amd64|arm64 client|server FILE runs in the container. Use `just package`.
set -euo pipefail
umask 022
source "$(dirname -- "${BASH_SOURCE[0]}")/../common.sh"
cd -- "$root"
arch=$1 what=$2 file=$3
if [[ ${4:-} == ci ]]; then ci_identity; else release_identity; fi
case $arch in
    amd64) machine=x86_64 ;;
    arm64) machine=aarch64 ;;
    *) die "unknown architecture: $arch" ;;
esac
triple=$machine-unknown-linux-gnu
if [[ $arch != "$(dpkg --print-architecture)" ]]; then
    rustup target add "$triple"
    export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc
    export PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_LIBDIR=/usr/lib/$machine-linux-gnu/pkgconfig:/usr/share/pkgconfig
    # For dpkg-shlibdeps.
    export DEB_HOST_ARCH=$arch
fi
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
stage="$work/stage"
binaries="$CARGO_TARGET_DIR/$triple/release"
if [[ $what == client ]]; then
    name=beamspeak
    description='Text chat and voice, in a window or a 3D tower'
    also='libvulkan1, libxkbcommon-x11-0, libwayland-client0'
    cargo build --locked --release --target "$triple" -p beamspeak-desktop -p beamspeak-spatial
    install_client "$binaries" "$stage"
else
    name=beamspeak-server
    description='Text chat and voice server, with its browser client and account service'
    also=ca-certificates
    cargo build --locked --release --target "$triple" -p beamspeak-server -p beamspeak-accounts -p beamspeak-store
    install_server "$binaries" "$stage"
fi

programs=()
for it in "$stage"/usr/bin/*; do
    [[ $(head -c 2 "$it") == '#!' ]] || programs+=("$it")
done
"$machine-linux-gnu-strip" --strip-unneeded "${programs[@]}"
mkdir -p "$work/debian" "$stage/DEBIAN"
printf 'Source: beamspeak\n\nPackage: %s\nArchitecture: any\n' "$name" >"$work/debian/control"
depends=$(cd "$work" && dpkg-shlibdeps -O $(printf -- '-e %s ' "${programs[@]#"$work"/}"))
cat >"$stage/DEBIAN/control" <<CONTROL
Package: $name
Version: $release_version-$release_build
Architecture: $arch
Maintainer: rfhold
Section: net
Priority: optional
Depends: ${depends#shlibs:Depends=}, $also
Description: $description
CONTROL
dpkg-deb --root-owner-group --build "$stage" "$file"
