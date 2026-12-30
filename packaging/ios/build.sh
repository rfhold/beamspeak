#!/usr/bin/env bash
# build.sh WORK FILE makes an Xcode archive of the app for iPhones and iPads. Use
# `just package ios`. It is not signed: Xcode does that when it uploads the app.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/../common.sh"
cd -- "$root"
archive="$1/BeamSpeak.xcarchive" output="$1/$2"
[[ $(uname -s) == Darwin ]] || die 'the app must be built on macOS'
need cargo xcodegen xcodebuild ditto lipo
if [[ ${3:-} == ci ]]; then
    ci_identity
    release_version=${release_version%%-*}
else
    release_identity
fi

scripts/build-phone.sh apple >&2
cd apps/apple
xcodegen generate --quiet >&2
xcodebuild archive -quiet -project BeamSpeak.xcodeproj -scheme BeamSpeak -configuration Release \
    -destination 'generic/platform=iOS' -derivedDataPath ../../target/xcode -archivePath "$archive" \
    CODE_SIGNING_ALLOWED=NO "MARKETING_VERSION=$release_version" "CURRENT_PROJECT_VERSION=$release_build" >&2

app="$archive/Products/Applications/BeamSpeak.app"
for field in CFBundleIdentifier:io.beamspeak "CFBundleShortVersionString:$release_version" \
    "CFBundleVersion:$release_build" DTPlatformName:iphoneos; do
    [[ $(/usr/libexec/PlistBuddy -c "Print :${field%%:*}" "$app/Info.plist") == "${field#*:}" ]] ||
        die "unexpected ${field%%:*}"
done
[[ $(lipo -archs "$app/BeamSpeak") == arm64 ]] || die 'expected a program for arm64'
ditto -c -k --sequesterRsrc --keepParent "$archive" "$output"
