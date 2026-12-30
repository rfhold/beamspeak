#!/usr/bin/env bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/../common.sh"
cd "$root"
need jq
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/packaging"
cp packaging/{ci,common}.sh "$tmp/packaging/"
cp .build.yaml "$tmp/"
jq -e '.version == 1 and .application == "beamspeak" and
    (.platforms | keys == ["android","arch","debian","ios","macos","windows"])' .build.yaml >/dev/null
for platform in android arch debian ios macos windows; do
    case "$platform" in
        windows) env=windows-cross ;;
        ios|macos) env=xcode ;;
        *) env=$platform ;;
    esac
    [[ $(jq -r ".platforms.$platform.environment" .build.yaml) == "$env" ]]
    if [[ $env != xcode ]]; then
        dockerfile=$(jq -r ".platforms.$platform.dockerfile" .build.yaml)
        [[ $dockerfile == "packaging/$platform/Dockerfile" ]]
        grep -w just "$dockerfile" >/dev/null
    fi
    mkdir "$tmp/packaging/$platform"
    cat >"$tmp/packaging/$platform/build.sh" <<'STUB'
#!/usr/bin/env bash
set -euo pipefail
[[ $CARGO_HOME == "$PWD/target/cargo" && $CARGO_TARGET_DIR == "$PWD/target/rust" ]]
case "$BUILD_PLATFORM" in
    windows) [[ $3 == ci ]]; output=$2 ;;
    android) [[ $1:$2:$4 == 0.1.0-rc.8:8:unsigned ]]; output=$3 ;;
    debian) [[ $2:$4 == client:ci ]]; output=$3 ;;
    arch) [[ $1 == ci ]]; output=$2/$3 ;;
    ios|macos) [[ $3 == ci ]]; output=$1/$2 ;;
esac
echo fixture >"$output"
STUB
    chmod +x "$tmp/packaging/$platform/build.sh"
done
cd "$tmp"
export BUILD_VERSION=0.1.0-rc.8 BUILD_NUMBER=8 BUILD_REVISION=5638064 CI=true
check() {
    export BUILD_PLATFORM=$1 BUILD_OUTPUT_DIR="$tmp/out/$1"
    shift
    bash packaging/ci.sh "$BUILD_PLATFORM"
    local files=("$BUILD_OUTPUT_DIR"/*) pattern file
    [[ ${#files[@]} == $# ]]
    for file in "$@"; do [[ -s $BUILD_OUTPUT_DIR/$file ]]; done
    while read -r pattern; do
        compgen -G "$BUILD_OUTPUT_DIR/$pattern" >/dev/null
    done < <(jq -r ".platforms.$BUILD_PLATFORM.artifacts[]" .build.yaml)
}
check windows beamspeak-windows-{amd64,arm64}-0.1.0-rc.8-8.zip
check android beamspeak-android-0.1.0-rc.8-8.apk
check debian beamspeak_0.1.0~rc.8-8_{amd64,arm64}.deb
check arch beamspeak-0.1.0rc.8-8-x86_64.pkg.tar.zst
check ios beamspeak-ios-0.1.0-rc.8-8.xcarchive.zip
check macos beamspeak-macos-0.1.0-rc.8-8.zip
if BUILD_VERSION=../unsafe bash packaging/ci.sh macos 2>/dev/null; then exit 1; fi
if BUILD_NUMBER=0 bash packaging/ci.sh macos 2>/dev/null; then exit 1; fi
