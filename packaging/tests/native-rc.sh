#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export trace=$work/trace
cat > "$work/git" <<'EOF'
#!/usr/bin/env bash
echo "$*" >> "$trace"
case $1 in
  status) echo "${dirty:-}" ;;
  rev-parse) if [[ $2 == HEAD ]]; then echo abc; else echo "${existing:-abc}"; fi ;;
  show-ref) [[ -n ${existing:-} ]] ;;
  for-each-ref) echo "${embedded:-${3#refs/tags/}}" ;;
  ls-remote)
    printf '%s\trefs/heads/main\n' "${remote_sha:-abc}"
    if [[ -n ${published:-} ]]; then printf 'abc\trefs/tags/v0.1.0-rc.10-ios\n'; fi ;;
  verify-tag) exit "${invalid:-0}" ;;
esac
EOF
chmod +x "$work/git"
export PATH="$work:$PATH"
reject() {
    if bash packaging/native-rc.sh "$1" 2>/dev/null; then exit 1; fi
}
touch "$trace"
for version in 0.1.0 0.1.0-rc.0 0.1.0-rc.10000 0.1.0-rc.9-ios; do
    reject "$version"
done
dirty=yes reject 0.1.0-rc.10
remote_sha=def reject 0.1.0-rc.10
invalid=1 reject 0.1.0-rc.10
existing=def reject 0.1.0-rc.10
existing=abc embedded=wrong reject 0.1.0-rc.10
published=yes reject 0.1.0-rc.10
if grep -q '^push ' "$trace"; then exit 1; fi
bash packaging/native-rc.sh 0.1.0-rc.10
grep -Fxq 'tag -s v0.1.0-rc.10 -m BeamSpeak v0.1.0-rc.10 abc' "$trace"
refs=(refs/tags/v0.1.0-rc.10 refs/tags/v0.1.0-rc.10-{android,arch,debian,ios,macos,windows})
grep -Fxq "push --atomic origin ${refs[*]}" "$trace"
for ref in "${refs[@]}"; do grep -Fxq "verify-tag $ref" "$trace"; done
