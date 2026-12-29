#!/usr/bin/env bash
# Uses the app in a simulator, on a server of its own. Needs a Mac and what
# scripts/build-phone.sh apple makes. test.sh [DEVICE_TYPE] [PICTURES]
set -euo pipefail
cd "$(dirname "$0")/../../.."
device=${1:-iPhone 18 Pro Max}
pictures=${2:-}
address="127.0.0.1:$((20000 + RANDOM))"
work=$(mktemp -d)
cleanup() {
    kill $(jobs -p) 2>/dev/null || true
    if [[ -n ${simulator:-} ]]; then
        xcrun simctl shutdown "$simulator" 2>/dev/null || true
        xcrun simctl delete "$simulator"
    fi
    rm -rf "$work"
}
simulator=
trap cleanup EXIT

cargo build --locked -p beamspeak-server --bin beamspeak-server -p beamspeak-native --example probe
cat >"$work/tower.json" <<END
{"floors":[{"left":{"name":"Harbor","url":"ws://$address","rooms":["general","music"]}}]}
END
target/debug/beamspeak-server "$address" --public-url="ws://$address" --voice-address=127.0.0.1 \
    --store="$work/store.sqlite" --files-dir="$work/files" --tower="$work/tower.json" >"$work/server.log" 2>&1 &
server=$!
for ((attempt = 0; attempt < 100; attempt++)); do
    kill -0 "$server" 2>/dev/null || break
    if grep -Fxq "server: ws://$address" "$work/server.log"; then break; fi
    sleep 0.1
done
if ! kill -0 "$server" 2>/dev/null || ! grep -Fxq "server: ws://$address" "$work/server.log"; then
    cat "$work/server.log" >&2
    exit 1
fi
# Muted, since a simulator plays on the Mac's own speakers.
target/debug/examples/probe "ws://$address" --channel lobby --seconds 1200 --muted --share --greet "good evening" >/dev/null 2>&1 &
probe=$!

cd apps/apple
xcodegen generate --quiet
simulator=$(xcrun simctl create "BeamSpeak test $$" "$device")
xcrun simctl bootstatus "$simulator" -b >/dev/null
# Keychain requires a local simulator signature. Never select a developer identity.
options=(-quiet -project BeamSpeak.xcodeproj -scheme BeamSpeak -destination "platform=iOS Simulator,id=$simulator"
    -parallel-testing-enabled NO -derivedDataPath ../../target/xcode CODE_SIGN_IDENTITY=- DEVELOPMENT_TEAM=
    CODE_SIGN_STYLE=Manual BEAMSPEAK_TEST_SERVER="ws://$address")
xcodebuild build-for-testing "${options[@]}"
xcrun simctl install "$simulator" ../../target/xcode/Build/Products/Debug-iphonesimulator/BeamSpeak.app
xcrun simctl privacy "$simulator" revoke microphone io.beamspeak
profile="$(xcrun simctl get_app_container "$simulator" io.beamspeak data)/Library/Application Support/BeamSpeak"
mkdir -p "$profile"
dd if=/dev/zero of="$profile/identity.key" bs=32 count=1 2>/dev/null
kill -0 "$server" "$probe"
status=0
xcodebuild test-without-building "${options[@]}" -resultBundlePath "$work/result.xcresult" || status=$?
if [ -n "$pictures" ]; then
    xcrun xcresulttool export attachments --path "$work/result.xcresult" --output-path "$pictures" >/dev/null
fi
profile="$(xcrun simctl get_app_container "$simulator" io.beamspeak data)/Library/Application Support/BeamSpeak"
test ! -e "$profile/identity.key"
test "$(wc -c <"$profile/identity.sha256")" -eq 32
exit $status
