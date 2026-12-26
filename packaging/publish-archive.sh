#!/usr/bin/env bash
# Uploads what `just package` built as files to download: those for one
# platform, or `all` of one commit with a release.json that lists them. Can be
# repeated, and never replaces a file. Needs FORGEJO_ACCESS_TOKEN, with
# permission to write packages, unless it is a --dry-run.
set +x
set -euo pipefail
unset token
token=${FORGEJO_ACCESS_TOKEN:-}
export -n token
unset FORGEJO_ACCESS_TOKEN
source "$(dirname -- "${BASH_SOURCE[0]}")/common.sh"
case "$#:${1:-}:${2:-}" in
    [12]:all: | 2:all:--dry-run) publish_targets=("${targets[@]}") ;;
    [12]:windows: | 2:windows:--dry-run) publish_targets=("${windows_targets[@]}") ;;
    [12]:macos: | 2:macos:--dry-run) publish_targets=(macos) ;;
    [12]:android: | 2:android:--dry-run) publish_targets=(android) ;;
    *) die 'usage: just publish windows|macos|android [--dry-run] or just publish-archive [--dry-run]' ;;
esac
need jq shasum
release_identity
destination="$forgejo_package_base/generic/beamspeak/v$release_version-$release_build"
files=() digests=() manifests=()
shopt -s nullglob dotglob
read_commit "${publish_targets[0]}"
for target in "${publish_targets[@]}"; do
    validate_artifact "$target"
    files+=("$file")
    digests+=("$digest")
    manifests+=("$release_dir/$target/manifest.json")
done
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
if [[ $1 == all ]]; then
    # Last, so that everything in it can be downloaded.
    jq -s '{app: .[0].app, version: .[0].version, build: .[0].build, commit: .[0].commit, artifacts: .}' \
        "${manifests[@]}" >"$work/release.json"
    files+=("$work/release.json")
    digests+=("$(sha256 "$work/release.json")")
fi
if [[ ${2:-} == --dry-run ]]; then
    for file in "${files[@]}"; do echo "would upload $file -> $destination/${file##*/}"; done
    exit
fi
[[ $token =~ ^[A-Za-z0-9]+$ ]] || die 'set FORGEJO_ACCESS_TOKEN to a Forgejo token with package write access'
need curl

# publish_file FILE DIGEST, and reads it back.
publish_file() {
    local name=${1##*/} url="$destination/${1##*/}" code status=
    code=$(request --output "$work/remote" "$url") || die "could not look for $name on Forgejo"
    if [[ $code == 404 ]]; then
        [[ $(sha256 "$1") == "$2" ]] || die "local file changed: $name"
        status=$(request --upload-file "$1" --output /dev/null "$url") || status=unknown
        code=$(request --output "$work/remote" "$url") || code=unknown
    fi
    [[ $code == 200 ]] || die "could not confirm $name (upload ${status:-none}, then $code)"
    [[ $(sha256 "$work/remote") == "$2" ]] || die "Forgejo has another $name, which stays as it is"
    echo "$url"
}
for i in "${!files[@]}"; do publish_file "${files[i]}" "${digests[i]}"; done
