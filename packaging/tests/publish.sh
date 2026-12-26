#!/usr/bin/env bash
# Publishes small stand-ins for the packages with a curl that only pretends.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/../common.sh"
unset FORGEJO_ACCESS_TOKEN BEAMSPEAK_PACKAGE_LOCAL
need jq shasum bsdtar ar
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$work"/{bin,remote,packaging}
cp "$root"/packaging/{common,publish-linux,publish-archive,publish-github}.sh "$work/packaging/"
root=$work
printf 'version=1.2.3\nbuild=4\n' >"$work/packaging/release.env"
cat >"$work/bin/git" <<'EOS'
#!/usr/bin/env bash
echo "$*" >>"$REMOTE/git"
EOS
chmod +x "$work/bin/git"
printf '[workspace.package]\nversion = "1.2.3"\n' >"$work/Cargo.toml"
release_identity
export PATH="$work/bin:$PATH" REMOTE="$work/remote" SENT="$work/sent" FAIL=

cat >"$work/bin/curl" <<'FAKE'
#!/usr/bin/env bash
set -euo pipefail
[[ ! ${FORGEJO_ACCESS_TOKEN+x} && ! ${token+x} && $* != *secret* && $1 == --disable ]]
IFS= read -r header
[[ $header == 'Authorization: token secret' ]]
output= upload= url=${!#}
while (($# > 1)); do
    case $1 in
        --output) output=$2 ;;
        --upload-file) upload=$2 ;;
    esac
    shift
done
[[ $url == https://git.holdenitdown.net/api/packages/rfhold/* ]]
if [[ -n $upload ]]; then
    echo "${upload##*/} ${url#*/rfhold/}" >>"$SENT"
    [[ ${upload##*/} != "$FAIL" ]] || { printf 500; exit; }
    [[ ! -e $REMOTE/${upload##*/} ]] || { printf 409; exit; }
    cp "$upload" "$REMOTE/"
    printf 201
elif [[ -f $REMOTE/${url##*/} ]]; then
    cp "$REMOTE/${url##*/}" "$output"
    printf 200
else
    printf 404
fi
FAKE
chmod +x "$work/bin/curl"

commit=abcdabcdabcdabcdabcdabcdabcdabcdabcdabcd
# fixture TARGET [COMMIT] [NAME]
fixture() {
    artifact_metadata "$1"
    local dir="$release_dir/$1" name=${3:-beamspeak}
    rm -rf "$dir" "$work/make"
    mkdir -p "$dir" "$work/make"
    case $1 in
        linux-deb-*)
            printf 'Package: %s\nVersion: 1.2.3-4\nArchitecture: %s\n' "$name" "$architecture" >"$work/make/control"
            (cd "$work/make" && bsdtar -czf control.tar.gz ./control && ar rc "$dir/$artifact" control.tar.gz) ;;
        linux-arch-*)
            printf 'pkgname = %s\npkgver = 1.2.3-4\narch = x86_64\n' "$name" >"$work/make/.PKGINFO"
            (cd "$work/make" && bsdtar --zstd -cf "$dir/$artifact" .PKGINFO) ;;
        *) echo "$1" >"$dir/$artifact" ;;
    esac
    manifest "$1" "$dir/$artifact" "${2:-$commit}" >"$dir/manifest.json"
}
fixtures() { for it in "${targets[@]}"; do fixture "$it"; done; }
publish() { FORGEJO_ACCESS_TOKEN=secret token=secret bash "$work/packaging/publish-$1.sh" "${@:2}"; }
# refuses REASON linux|archive ARGUMENTS...
refuses() {
    local reason=$1 said
    shift
    if said=$(publish "$@" 2>&1); then die "should have failed: $reason"; fi
    [[ $said == *"$reason"* ]] || die "expected '$reason': $said"
    [[ $said != *secret* ]] || die 'the token was shown'
}
sends_nothing() {
    refuses "$@"
    [[ ! -e $SENT ]] || die 'uploaded before everything was checked'
}

fixtures
[[ $(publish linux --dry-run | wc -l) -eq 3 && $(publish archive all --dry-run | wc -l) -eq 8 && ! -e $SENT ]]
sends_nothing usage linux --upload
sends_nothing usage archive ios
sends_nothing usage archive all --dry-run extra
echo changed >>"$release_dir/windows-arm64/beamspeak-windows-arm64-1.2.3-4.zip"
sends_nothing 'mismatch for windows-arm64' archive all
fixture windows-arm64
fixture linux-arch-amd64 "${commit//a/b}"
sends_nothing 'expected commit' linux
fixture linux-arch-amd64 "" other
sends_nothing 'expected pkgname beamspeak' linux
fixtures
fixture linux-deb-arm64 "" other
sends_nothing 'expected Package beamspeak' linux
fixture linux-deb-arm64
fixture linux-deb-amd64 local
sends_nothing 'clean Git commit' linux
rm -r "$release_dir/macos"
fixture linux-deb-amd64
sends_nothing 'just the package and manifest for macos' archive all
fixtures
printf 'version=1.2.4\nbuild=4\n' >"$work/packaging/release.env"
sends_nothing 'does not match the crates' linux
printf 'version=1.2.3\nbuild=4\n' >"$work/packaging/release.env"

publish linux >/dev/null
diff - "$SENT" <<'SENT'
beamspeak_1.2.3-4_amd64.deb debian/pool/trixie/main/upload
beamspeak_1.2.3-4_arm64.deb debian/pool/trixie/main/upload
beamspeak-1.2.3-4-x86_64.pkg.tar.zst arch/beamspeak
SENT
refuses 'already published' linux

rm -f "$REMOTE"/* "$SENT"
publish archive windows >/dev/null
[[ $(wc -l <"$SENT") -eq 2 ]]
FAIL=beamspeak-macos-1.2.3-4.zip refuses 'could not confirm' archive all
[[ ! -e $REMOTE/release.json ]]
publish archive all >/dev/null
jq -e '.app == "beamspeak" and .build == 4 and (.artifacts | length == 7)' "$REMOTE/release.json" >/dev/null
[[ $(tail -n 1 "$SENT") == 'release.json generic/beamspeak/v1.2.3-4/release.json' ]]
cp "$SENT" "$work/before"
publish archive all >/dev/null
echo another >"$REMOTE/beamspeak-macos-1.2.3-4.zip"
refuses 'Forgejo has another' archive macos
cmp "$SENT" "$work/before"

cat >"$work/bin/gh" <<'FAKE'
#!/usr/bin/env bash
set -euo pipefail
hub=$REMOTE/hub
case "$1 $2" in
    api\ *) [[ $2 == */commits/$(cat "$REMOTE/pushed") ]] ;;
    'release create') mkdir "$hub"; echo true >"$hub.draft"; echo "$8" >"$hub.commit" ;;
    'release upload') [[ ! -e $hub/${4##*/} && ${4##*/} != "$FAIL" ]]; cp "$4" "$hub/" ;;
    'release edit') echo false >"$hub.draft" ;;
    'release view')
        [[ -d $hub ]]
        for it in "$hub"/*; do
            [[ -f $it ]] || continue
            jq -n --arg name "${it##*/}" --arg digest "sha256:$(shasum -a 256 <"$it" | cut -d' ' -f1)" '{$name,$digest}'
        done | jq -s --arg commit "$(cat "$hub.commit")" --argjson draft "$(cat "$hub.draft")" \
            '{assets: ., targetCommitish: $commit, isDraft: $draft}' ;;
    *) exit 1 ;;
esac
FAKE
chmod +x "$work/bin/gh"
rm -rf "$release_dir"
echo none >"$REMOTE/pushed"
refuses 'nothing is built' github
fixtures
rm -r "$release_dir/macos"
refuses "push commit $commit" github
echo "$commit" >"$REMOTE/pushed"
if FAIL=beamspeak-windows-arm64.zip publish github >/dev/null 2>&1; then die 'should have failed'; fi
[[ $(cat "$REMOTE/hub.draft") == true ]]
publish github >/dev/null 2>&1
[[ $(cat "$REMOTE/hub.draft") == false ]]
fixture macos
publish github >/dev/null
diff - <(LC_ALL=C ls "$REMOTE/hub") <<'FILES'
beamspeak-android.apk
beamspeak-macos.zip
beamspeak-windows-amd64.zip
beamspeak-windows-arm64.zip
beamspeak-x86_64.pkg.tar.zst
beamspeak_amd64.deb
beamspeak_arm64.deb
FILES
echo another >"$REMOTE/hub/beamspeak-macos.zip"
refuses 'GitHub has another' github
echo "${commit//a/b}" >"$REMOTE/hub.commit"
refuses 'from another commit' github
grep -q "push --quiet origin $commit:refs/tags/v1.2.3-4" "$REMOTE/git"
echo 'publish tests passed'
