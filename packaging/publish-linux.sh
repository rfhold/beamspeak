#!/usr/bin/env bash
# Uploads what `just package` built to the feeds for Debian and Arch. Needs
# FORGEJO_ACCESS_TOKEN, with permission to write packages, unless it is a
# --dry-run.
set +x
set -euo pipefail
unset token
token=${FORGEJO_ACCESS_TOKEN:-}
export -n token
unset FORGEJO_ACCESS_TOKEN
source "$(dirname -- "${BASH_SOURCE[0]}")/common.sh"
[[ $# == 0 || $* == --dry-run ]] || die 'usage: just publish linux [--dry-run]'
need jq shasum bsdtar awk
release_identity

# Whether FILE says what it should, by KEY VALUE... in its METADATA.
check_fields() {
    local file=$1 fields=$2
    shift 2
    while (($#)); do
        [[ $(awk -F '(: | = )' -v key="$1" '$1 == key {print $2}' <<<"$fields") == "$2" ]] ||
            die "expected $1 $2 in $file"
        shift 2
    done
}

deb_url="$forgejo_package_base/debian/pool/trixie/main/upload"
urls=("$deb_url" "$deb_url" "$forgejo_package_base/arch/beamspeak")
files=() digests=()
shopt -s nullglob dotglob
read_commit "${linux_targets[0]}"
for target in "${linux_targets[@]}"; do
    validate_artifact "$target"
    if [[ $target == linux-deb-* ]]; then
        fields=$(bsdtar -xOf "$file" 'control.tar.*' | bsdtar -xOf - ./control)
        check_fields "$file" "$fields" Package beamspeak Version "$release_version-$release_build" \
            Architecture "$architecture"
    else
        fields=$(bsdtar -xOf "$file" .PKGINFO)
        check_fields "$file" "$fields" pkgname beamspeak pkgver "$release_version-$release_build" \
            arch "$architecture"
    fi
    files+=("$file")
    digests+=("$digest")
done

if [[ ${1:-} == --dry-run ]]; then
    for i in "${!files[@]}"; do echo "would upload ${files[i]} -> ${urls[i]}"; done
    exit
fi
[[ $token =~ ^[A-Za-z0-9]+$ ]] || die 'set FORGEJO_ACCESS_TOKEN to a Forgejo token with package write access'
need curl
for i in "${!files[@]}"; do
    file=${files[i]}
    [[ $(sha256 "$file") == "${digests[i]}" ]] || die "local file changed: $file"
    status=$(request --upload-file "$file" --output /dev/null "${urls[i]}") || status=unknown
    case $status in
        201) echo "uploaded ${file##*/} -> ${urls[i]}" ;;
        409) die "already published, so raise the build in release.env: ${file##*/}" ;;
        [1-4]??) die "Forgejo refused ${file##*/} (HTTP $status)" ;;
        *) die "upload outcome unknown for ${file##*/} ($status); check Forgejo before retrying" ;;
    esac
done
