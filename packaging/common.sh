# Shared by the scripts here.
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
linux_targets=(linux-deb-amd64 linux-deb-arm64 linux-arch-amd64)
windows_targets=(windows-amd64 windows-arm64)
targets=("${linux_targets[@]}" "${windows_targets[@]}" macos android)
forgejo_package_base=https://git.holdenitdown.net/api/packages/rfhold

die() { printf '%s: %s\n' "${0##*/}" "$*" >&2; exit 1; }

need() {
    local tool
    for tool; do command -v "$tool" >/dev/null || die "required tool not found: $tool"; done
}

# Raise `build` in release.env to publish the same version again.
release_identity() {
    local version= build= cargo_version
    source "$root/packaging/release.env"
    [[ $version =~ ^(0|[1-9][0-9]{0,4})\.(0|[1-9][0-9]?)\.(0|[1-9][0-9]?)$ ]] ||
        die 'use a numeric MAJOR.MINOR.PATCH version (minor and patch at most 99)'
    [[ $build =~ ^[1-9][0-9]{0,3}$ ]] || die 'use a build number from 1 through 9999'
    cargo_version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml")
    [[ $cargo_version == "$version" ]] ||
        die "release version $version does not match the crates, which have $cargo_version"
    release_version=$version release_build=$build
    release_dir="$root/target/packages/v$version-$build"
}

ci_identity() {
    [[ ${BUILD_VERSION:?} =~ ^(0|[1-9][0-9]{0,4})\.(0|[1-9][0-9]?)\.(0|[1-9][0-9]?)(-rc\.[1-9][0-9]*)?$ ]] ||
        die 'expected MAJOR.MINOR.PATCH or MAJOR.MINOR.PATCH-rc.N'
    [[ ${BUILD_NUMBER:?} =~ ^[1-9][0-9]{0,3}$ ]] || die 'use a build number from 1 through 9999'
    release_build=$BUILD_NUMBER
    release_version=$BUILD_VERSION
    case "$BUILD_PLATFORM" in
        debian) release_version=${BUILD_VERSION/-rc./~rc.} ;;
        arch) release_version=${BUILD_VERSION/-rc./rc.} ;;
    esac
}

artifact_metadata() {
    local release="$release_version-$release_build"
    signature=unsigned
    case "$1" in
        linux-deb-amd64) architecture=amd64; artifact="beamspeak_${release}_amd64.deb" ;;
        linux-deb-arm64) architecture=arm64; artifact="beamspeak_${release}_arm64.deb" ;;
        linux-arch-amd64) architecture=x86_64; artifact="beamspeak-$release-x86_64.pkg.tar.zst" ;;
        windows-amd64) architecture=amd64; artifact="beamspeak-windows-amd64-$release.zip" ;;
        windows-arm64) architecture=arm64; artifact="beamspeak-windows-arm64-$release.zip" ;;
        macos) architecture=arm64,x86_64; artifact="beamspeak-macos-$release.zip"; signature=developer-id-notarized ;;
        # Only for the App Store, so it is not among the targets to publish.
        ios) architecture=arm64; artifact="beamspeak-ios-$release.xcarchive.zip" ;;
        android) architecture=arm64-v8a,x86_64; artifact="beamspeak-android-$release.apk"; signature=release-key ;;
        *) die "unknown package target: $1 (choose ${targets[*]})" ;;
    esac
}

sha256() { shasum -a 256 <"$1" | awk '{print $1}'; }
size() { wc -c <"$1" | tr -d '[:space:]'; }

# manifest TARGET FILE COMMIT, after artifact_metadata
manifest() {
    jq -n --arg app beamspeak --arg target "$1" --arg architecture "$architecture" \
        --arg version "$release_version" --argjson build "$release_build" --arg commit "$3" \
        --arg signature "$signature" --arg file "$artifact" \
        --argjson size "$(size "$2")" --arg sha256 "$(sha256 "$2")" \
        '{$app,$target,$architecture,$version,$build,$commit,$signature,$file,$size,$sha256}'
}

# package_release TARGET COMMAND... runs the command with a work directory and
# the name of the file to make there.
package_release() (
    local target=$1 commit=local dest work file
    shift
    need git jq shasum
    release_identity
    artifact_metadata "$target"
    if [[ ${BEAMSPEAK_PACKAGE_LOCAL:-0} == 1 ]]; then
        release_dir="$root/target/packages/local/v$release_version-$release_build"
        if [[ $target == macos ]]; then signature=ad-hoc; fi
        rm -rf -- "$release_dir/$target"
    else
        commit=$(git rev-parse HEAD)
        [[ -z $(git status --porcelain --untracked-files=normal) ]] ||
            die 'a publishable package needs a clean tree (BEAMSPEAK_PACKAGE_LOCAL=1 for a local check)'
    fi
    dest="$release_dir/$target"
    [[ ! -e $dest && ! -L $dest ]] || die "package already exists: $dest"
    mkdir -p "$release_dir"
    work=$(mktemp -d "$release_dir/.build-$target.XXXXXXXX")
    trap 'rm -rf -- "$work"' EXIT

    "$@" "$work" "$artifact"

    file="$work/$artifact"
    [[ -f $file && -s $file && ! -L $file ]] || die "missing artifact: $artifact"
    if [[ $commit != local ]]; then
        [[ -z $(git status --porcelain --untracked-files=normal) && $(git rev-parse HEAD) == "$commit" ]] ||
            die 'source changed during the build'
    fi
    manifest "$target" "$file" "$commit" >"$work/manifest.json"
    mkdir "$dest"
    mv -- "$file" "$work/manifest.json" "$dest/"
    printf '%s\n' "$dest"
)

read_commit() {
    local manifest="$release_dir/$1/manifest.json"
    [[ -f $manifest ]] || die "missing package: $1 (${manifest%/*})"
    commit=$(jq -er '.commit | strings' "$manifest") || die "invalid manifest: $manifest"
    [[ $commit =~ ^([0-9a-f]{40}|[0-9a-f]{64})$ ]] || die 'publish only packages from a clean Git commit'
}

# Sets `file` and `digest`. All must be from the same `commit`.
validate_artifact() {
    local target=$1 dir="$release_dir/$1" entries
    artifact_metadata "$target"
    file="$dir/$artifact"
    entries=("$dir"/*)
    [[ ${#entries[@]} == 2 && -s $file && ! -L $file && -f $dir/manifest.json ]] ||
        die "expected just the package and manifest for $target"
    manifest "$target" "$file" "$commit" | jq -e --slurpfile it "$dir/manifest.json" '[.] == $it' >/dev/null ||
        die "manifest or checksum mismatch for $target (expected commit $commit)"
    digest=$(sha256 "$file")
}

# request CURL_ARGUMENTS... prints the HTTP status. The token does not become
# an argument, which other programs could see.
request() {
    printf 'Authorization: token %s\n' "$token" |
        curl --disable --silent --proto '=https' --http1.1 --connect-timeout 15 --max-time 600 \
            --header @- --header 'Expect:' --write-out '%{http_code}' "$@" 2>/dev/null
}

# install_client BINARIES STAGE
install_client() {
    local assets="$root/packaging/assets"
    install -Dm755 "$1/beamspeak-desktop" "$2/usr/bin/beamspeak"
    install -Dm755 "$1/beamspeak-spatial" "$2/usr/bin/beamspeak-tower"
    install -Dm644 -t "$2/usr/share/applications" "$assets"/*.desktop
    install -Dm644 "$assets/beamspeak.svg" "$2/usr/share/icons/hicolor/scalable/apps/beamspeak.svg"
}

# install_server BINARIES STAGE
install_server() {
    install -Dm755 -t "$2/usr/bin" "$1/beamspeak-server" "$1/beamspeak-accounts" "$1/beamspeak-store" \
        "$root/packaging/assets/beamspeak-backup"
    install -Dm644 -t "$2/usr/lib/systemd/system" "$root"/packaging/assets/*.service
    mkdir -p "$2/usr/share/beamspeak"
    cp -r --no-preserve=mode "$root/target/web" "$2/usr/share/beamspeak/web"
}
