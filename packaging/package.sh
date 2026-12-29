#!/usr/bin/env bash
set -euo pipefail
umask 022
unset FORGEJO_ACCESS_TOKEN token
source "$(dirname -- "${BASH_SOURCE[0]}")/common.sh"
cd -- "$root"

# in_container NAME COMMAND... uses packaging/NAME/Dockerfile, and target/NAME
# for what it builds.
# `mounts` may hold more arguments for Docker.
mounts=()
in_container() {
    local name=$1 user
    shift
    need docker
    docker build -q -t "beamspeak-$name" "packaging/$name" >/dev/null
    mkdir -p "target/$name/cargo"
    # So that the files belong to whoever runs this. Rootless Docker already
    # turns root into them.
    user=$(id -u):$(id -g)
    [[ $(docker info --format '{{.SecurityOptions}}') != *name=rootless* ]] || user=0:0
    docker run --rm --user "$user" -v "$root:/src" -w /src "${mounts[@]}" \
        -e HOME=/tmp -e CARGO_HOME="/src/target/$name/cargo" -e CARGO_TARGET_DIR="/src/target/$name/target" \
        "beamspeak-$name" "$@" >&2
}

arch() {
    local work=$1
    need makepkg cargo
    cargo build --locked --release -p beamspeak-desktop -p beamspeak-spatial
    install_client target/release "$work/stage"
    cp packaging/arch/PKGBUILD "$work/"
    cd "$work"
    BEAMSPEAK_VERSION=$release_version BEAMSPEAK_BUILD=$release_build BEAMSPEAK_STAGE="$work/stage" \
        BUILDDIR="$work" PKGDEST="$work" SRCDEST="$work" LOGDEST="$work" PKGEXT=.pkg.tar.zst \
        makepkg --force --nocolor --nosign >&2
    cd "$root"
}

# In a container, so that it links to the libraries of Debian 13.
debian() { in_container debian packaging/debian/build.sh "$1" client "${2#"$root"/}/$3"; }
windows() { in_container windows packaging/windows/build.sh "$1" "${2#"$root"/}/$3"; }

# Phones only take an update that has the same signature as what it replaces.
android() {
    local keystore=${BEAMSPEAK_ANDROID_KEYSTORE:-} name
    [[ -n $keystore ]] || die 'set BEAMSPEAK_ANDROID_KEYSTORE'
    [[ -s $keystore ]] || die 'BEAMSPEAK_ANDROID_KEYSTORE is not a file'
    [[ -n ${BEAMSPEAK_ANDROID_KEYSTORE_PASSWORD:-} ]] || die 'set BEAMSPEAK_ANDROID_KEYSTORE_PASSWORD'
    mounts=(-v "$(realpath -- "$keystore"):/keystore:ro")
    # Without values, so that no password is in the arguments of Docker.
    for name in KEYSTORE_PASSWORD KEY_ALIAS KEY_PASSWORD; do mounts+=(-e "BEAMSPEAK_ANDROID_$name"); done
    in_container android packaging/android/build.sh "$release_version" "$release_build" "${1#"$root"/}/$2"
}

case "$#:${1:-}" in
    1:arch) package_release linux-arch-amd64 arch ;;
    1:debian) for it in amd64 arm64; do package_release "linux-deb-$it" debian "$it"; done ;;
    1:windows) for it in amd64 arm64; do package_release "windows-$it" windows "$it"; done ;;
    1:macos) package_release macos packaging/macos/build.sh ;;
    1:ios) package_release ios packaging/ios/build.sh ;;
    1:android) package_release android android ;;
    1:server)
        # Only for `just deploy`, so it is not published.
        [[ -f target/web/index.html ]] || die "run just web first, as the server package has the browser client"
        release_identity
        file="target/packages/beamspeak-server_$release_version-${release_build}_amd64.deb"
        mkdir -p target/packages
        in_container debian packaging/debian/build.sh amd64 server "$file"
        echo "$file" ;;
    *) die "usage: just package arch|debian|windows|macos|ios|android|server" ;;
esac
