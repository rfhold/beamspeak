#!/usr/bin/env bash
set -euo pipefail
umask 022
source "$(dirname -- "${BASH_SOURCE[0]}")/common.sh"
cd "$root"
[[ $# == 1 && $1 == "${BUILD_PLATFORM:?}" ]] || die 'expected just ci BUILD_PLATFORM'
[[ ${BUILD_OUTPUT_DIR:?} == /* ]] || die 'expected an absolute BUILD_OUTPUT_DIR'
[[ -n ${BUILD_REVISION:?} ]] || die 'missing revision'
ci_identity
export CARGO_HOME="$root/target/cargo" CARGO_TARGET_DIR="$root/target/rust"
if [[ $1 == arch ]]; then export RUSTUP_HOME="$root/target/rustup"; fi
mkdir -p "$CARGO_HOME" "$CARGO_TARGET_DIR" "$BUILD_OUTPUT_DIR"
work=$(mktemp -d "$root/target/.ci.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT

build() {
    local target=$1
    artifact_metadata "$target"
    case "$target" in
        windows-*) packaging/windows/build.sh "$architecture" "${work#"$root"/}/$artifact" ci ;;
        linux-deb-*) packaging/debian/build.sh "$architecture" client "$work/$artifact" ci ;;
        linux-arch-amd64) bash packaging/arch/build.sh ci "$work" "$artifact" ;;
        android) packaging/android/build.sh "$BUILD_VERSION" "$release_build" "$work/$artifact" unsigned ;;
        ios|macos) "packaging/$target/build.sh" "$work" "$artifact" ci ;;
    esac
    [[ -f $work/$artifact && -s $work/$artifact && ! -L $work/$artifact ]] || die "missing $artifact"
    mv "$work/$artifact" "$BUILD_OUTPUT_DIR/"
}

case "$1" in
    windows) for target in "${windows_targets[@]}"; do build "$target"; done ;;
    debian) for arch in amd64 arm64; do build "linux-deb-$arch"; done ;;
    arch) build linux-arch-amd64 ;;
    android|ios|macos) build "$1" ;;
    *) die "unsupported platform: $1" ;;
esac
