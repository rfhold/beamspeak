#!/usr/bin/env bash
# Uploads what `just package` built. Needs FORGEJO_ACCESS_TOKEN, with
# permission to write packages, unless it is a --dry-run.
set -euo pipefail
token=${FORGEJO_ACCESS_TOKEN:-}
export -n token
unset FORGEJO_ACCESS_TOKEN
source "$(dirname -- "${BASH_SOURCE[0]}")/common.sh"

case "${1:-}:${2:-}" in
    linux:|linux:--dry-run) ;;
    macos:*) die "there is no macOS package yet" ;;
    *) die "usage: just publish linux|macos [--dry-run]" ;;
esac
base=https://git.holdenitdown.net/api/packages/rfhold
files=("$out/beamspeak-$version-$release-x86_64.pkg.tar.zst" "$out/beamspeak_$version-${release}_amd64.deb")
urls=("$base/arch/beamspeak" "$base/debian/pool/trixie/main/upload")
for file in "${files[@]}"; do [[ -s $file ]] || die "missing package: $file"; done
for i in "${!files[@]}"; do
    if [[ ${2:-} == --dry-run ]]; then
        echo "would upload ${files[i]} -> ${urls[i]}"
        continue
    fi
    [[ $token =~ ^[A-Za-z0-9]+$ ]] || die "set FORGEJO_ACCESS_TOKEN"
    # Not as an argument, which other programs could see.
    status=$(printf 'Authorization: token %s\n' "$token" |
        curl --disable --silent --proto '=https' --http1.1 --max-time 600 --header @- --header 'Expect:' \
            --upload-file "${files[i]}" --output /dev/null --write-out '%{http_code}' "${urls[i]}") ||
        die "upload outcome unknown, check Forgejo: ${files[i]}"
    case $status in
        201) echo "uploaded ${files[i]##*/}" ;;
        409) die "already published, so raise the version or release: ${files[i]##*/}" ;;
        *) die "HTTP $status for ${files[i]##*/}" ;;
    esac
done
