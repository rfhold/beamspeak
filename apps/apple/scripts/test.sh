#!/usr/bin/env bash
# Uses the app in a simulator, on a server of its own. Needs a Mac and what
# scripts/build-phone.sh apple makes. test.sh [SIMULATOR] [PICTURES]
set -euo pipefail
cd "$(dirname "$0")/../../.."
simulator=${1:-iPhone 18 Pro Max}
pictures=${2:-}
address=127.0.0.1:18901
work=$(mktemp -d)
trap 'kill $(jobs -p) 2>/dev/null || true; rm -rf "$work"' EXIT

cargo build --locked -p beamspeak-server -p beamspeak-native --bins --examples
cat >"$work/tower.json" <<END
{"floors":[{"left":{"name":"Harbor","url":"ws://$address","rooms":["general","music"]}}]}
END
target/debug/beamspeak-server $address --public-url=ws://$address --voice-address=127.0.0.1 \
    --store="$work/store.sqlite" --tower="$work/tower.json" >"$work/server.log" 2>&1 &
sleep 2
# Muted, since a simulator plays on the Mac's own speakers.
target/debug/examples/probe ws://$address --channel lobby --seconds 1200 --muted --greet "good evening" >/dev/null 2>&1 &

cd apps/apple
xcodegen generate --quiet
xcrun simctl bootstatus "$simulator" -b >/dev/null
xcrun simctl uninstall "$simulator" io.beamspeak || true
status=0
xcodebuild test -quiet -project BeamSpeak.xcodeproj -scheme BeamSpeak -destination "platform=iOS Simulator,name=$simulator" \
    -derivedDataPath ../../target/xcode -resultBundlePath "$work/result.xcresult" CODE_SIGNING_ALLOWED=NO \
    BEAMSPEAK_TEST_SERVER="ws://$address" || status=$?
if [ -n "$pictures" ]; then
    xcrun xcresulttool export attachments --path "$work/result.xcresult" --output-path "$pictures" >/dev/null
fi
exit $status
