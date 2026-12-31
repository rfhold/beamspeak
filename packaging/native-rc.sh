#!/usr/bin/env bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/common.sh"
[[ $# == 1 && $1 == *-rc.* ]] || die 'usage: just native-rc X.Y.Z-rc.N'
version=${1%-rc.*}
build=${1##*-rc.}
[[ $version =~ ^(0|[1-9][0-9]{0,4})\.(0|[1-9][0-9]?)\.(0|[1-9][0-9]?)$ &&
   $build =~ ^[1-9][0-9]{0,3}$ && $1 == "$version-rc.$build" ]] || die 'expected X.Y.Z-rc.N'
tag=v$1
changes=$(git status --porcelain)
[[ -z $changes ]] || die 'commit local changes before releasing'
revision=$(git rev-parse HEAD)
remote=$(git ls-remote --refs --exit-code origin refs/heads/main "refs/tags/$tag" "refs/tags/$tag-*" "refs/tags/release/$tag")
[[ $remote == "$revision"$'\t'refs/heads/main ]] || die 'use an unused version at the current origin/main commit'
refs=()
for name in "$tag" "$tag"-{android,arch,debian,ios,macos,windows}; do
    ref=refs/tags/$name
    if git show-ref --verify --quiet "$ref"; then
        [[ $(git for-each-ref --format='%(tag)' "$ref") == "$name" ]] || die "mismatched tag name for $name"
        [[ $(git rev-parse "$ref^{commit}") == "$revision" ]] || die "$name already names another commit"
    else
        git tag -s "$name" -m "BeamSpeak $name" "$revision"
    fi
    git verify-tag "$ref"
    refs+=("$ref")
done
git push --atomic origin "${refs[@]}"
