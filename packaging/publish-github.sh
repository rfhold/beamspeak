#!/usr/bin/env bash
# Uploads what `just package` built to a release on GitHub, with whatever
# platforms are there. Can be repeated to add others, and never replaces a
# file. Needs a `gh` that is signed in.
#
# The files have no version in their names, so that links to
# releases/latest/download/FILE stay valid.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/common.sh"
repository=rfhold/beamspeak
[[ $# == 0 || $* == --dry-run ]] || die 'usage: just publish github [--dry-run]'
need gh git jq shasum
release_identity
tag="v$release_version-$release_build"
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
shopt -s nullglob dotglob

commit= names=()
declare -A digests
for target in "${targets[@]}"; do
    [[ -e $release_dir/$target ]] || { echo "without $target, which is not built" >&2; continue; }
    [[ -n $commit ]] || read_commit "$target"
    validate_artifact "$target"
    name=${artifact/[-_]$release_version-$release_build/}
    cp -- "$file" "$work/$name"
    [[ $(sha256 "$work/$name") == "$digest" ]] || die "local file changed: $file"
    names+=("$name")
    digests[$name]=$digest
done
((${#names[@]})) || die "nothing is built in $release_dir"
if [[ ${1:-} == --dry-run ]]; then
    for name in "${names[@]}"; do echo "would upload $name -> $repository $tag"; done
    exit
fi

gh api "repos/$repository/commits/$commit" --silent 2>/dev/null || die "push commit $commit to GitHub first"
# Forgejo copies itself to GitHub and removes tags there that it does not have,
# which would hide the release. This also refuses to move the tag.
git -C "$root" push --quiet origin "$commit:refs/tags/$tag"
if ! gh release view "$tag" -R "$repository" >/dev/null 2>&1; then
    # Hidden until the files are there.
    gh release create "$tag" -R "$repository" --draft --target "$commit" --title "BeamSpeak $release_version" \
        --notes "Build $release_build, from commit $commit." >/dev/null
fi
there=$(gh release view "$tag" -R "$repository" --json assets,targetCommitish,isDraft)
[[ $(jq -r .targetCommitish <<<"$there") == "$commit" ]] ||
    die "$tag on GitHub is from another commit, so raise the build in release.env"
for name in "${names[@]}"; do
    found=$(jq -r --arg name "$name" '.assets[] | select(.name == $name) | .digest' <<<"$there")
    if [[ -z $found ]]; then
        gh release upload "$tag" "$work/$name" -R "$repository" >/dev/null
        echo "uploaded $name"
    else
        [[ $found == "sha256:${digests[$name]}" ]] || die "GitHub has another $name, which stays as it is"
        echo "already there: $name"
    fi
done
[[ $(jq -r .isDraft <<<"$there") == false ]] || gh release edit "$tag" -R "$repository" --draft=false --latest >/dev/null
echo "https://github.com/$repository/releases/tag/$tag"
