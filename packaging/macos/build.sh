#!/usr/bin/env bash
# build.sh WORK FILE makes BeamSpeak.app for both kinds of Mac. Use
# `just package macos`.
set -euo pipefail
umask 022
source "$(dirname -- "${BASH_SOURCE[0]}")/../common.sh"
cd -- "$root"
work=$1 output="$1/$2"
[[ $(uname -s) == Darwin ]] || die 'the app must be built on macOS'
need cargo rustup cmake jq lipo iconutil sips ditto plutil
xcrun --find metal >/dev/null || die 'Xcode with its Metal toolchain is needed'
if [[ ${3:-} == ci ]]; then
    ci_identity
    release_version=${release_version%%-*}
else
    release_identity
fi

signer=-
if [[ ${3:-} != ci && ${BEAMSPEAK_PACKAGE_LOCAL:-0} != 1 ]]; then
    identity=${BEAMSPEAK_MACOS_SIGN_IDENTITY:-}
    profile=${BEAMSPEAK_MACOS_NOTARY_PROFILE:-}
    [[ -n $identity && -n $profile ]] ||
        die 'set BEAMSPEAK_MACOS_SIGN_IDENTITY and BEAMSPEAK_MACOS_NOTARY_PROFILE'
    signer=$(/usr/bin/security find-identity -v -p codesigning | awk -F '"' -v identity="$identity" '
        $2 ~ /^Developer ID Application: / {
            split($1, fields, " ")
            hash = fields[2]
            if ($2 == identity || tolower(hash) == tolower(identity)) selected[hash] = 1
        }
        END {
            for (hash in selected) { result = hash; count++ }
            if (count == 1) print result; else exit 1
        }
    ') || die 'select exactly one valid Developer ID Application identity'
fi

export MACOSX_DEPLOYMENT_TARGET=12.3
# Rather than one from Homebrew, which others do not have.
export OPUS_NO_PKG=1
architectures=(aarch64-apple-darwin x86_64-apple-darwin)
rustup target add "${architectures[@]}" >&2
for triple in "${architectures[@]}"; do
    cargo build --locked --release --target "$triple" -p beamspeak-desktop -p beamspeak-spatial >&2
done

app="$work/BeamSpeak.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$work/beamspeak.iconset"
for pair in desktop:beamspeak spatial:beamspeak-tower; do
    program="$app/Contents/MacOS/${pair#*:}"
    built=()
    for triple in "${architectures[@]}"; do
        built+=("${CARGO_TARGET_DIR:-target}/$triple/release/beamspeak-${pair%:*}")
    done
    lipo -create -output "$program" "${built[@]}"
    strip -x "$program"
    others=$(otool -L "$program" | awk '/^\t/ && $1 !~ "^(/usr/lib|/System/Library)/" {print $1}')
    [[ -z $others ]] || die "needs libraries that others do not have: $others"
done
for side in 16 32 128 256; do
    for scale in 1 2; do
        suffix=$([[ $scale == 1 ]] || echo @2x)
        sips -z $((side * scale)) $((side * scale)) crates/web/static/icon-512.png \
            --out "$work/beamspeak.iconset/icon_${side}x$side$suffix.png" >/dev/null
    done
done
iconutil -c icns "$work/beamspeak.iconset" -o "$app/Contents/Resources/beamspeak.icns"
cat >"$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>BeamSpeak</string>
    <key>CFBundleIdentifier</key><string>io.beamspeak</string>
    <key>CFBundleExecutable</key><string>beamspeak</string>
    <key>CFBundleIconFile</key><string>beamspeak</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$release_version</string>
    <key>CFBundleVersion</key><string>$release_build</string>
    <key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.social-networking</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>LSFileQuarantineEnabled</key><true/>
    <key>NSMicrophoneUsageDescription</key><string>So that others hear you when you join voice.</string>
    <key>NSCameraUsageDescription</key><string>So that others see you when you share your camera.</string>
</dict>
</plist>
PLIST
plutil -lint "$app/Contents/Info.plist" >&2

if [[ ${3:-} == ci ]]; then
    exec ditto -c -k --sequesterRsrc --keepParent "$app" "$output"
fi

sign=(/usr/bin/codesign --force --sign "$signer" --entitlements packaging/macos/BeamSpeak.entitlements)
if [[ $signer != - ]]; then sign+=(--options runtime --timestamp); fi
"${sign[@]}" --identifier io.beamspeak.tower "$app/Contents/MacOS/beamspeak-tower"
"${sign[@]}" "$app"
/usr/bin/codesign --verify --deep --strict "$app"
if [[ $signer != - ]]; then
    ditto -c -k --keepParent "$app" "$work/submission.zip"
    reply=$(xcrun notarytool submit "$work/submission.zip" --keychain-profile "$profile" \
        --wait --timeout 12m --output-format json) || die 'Apple notarization did not complete'
    jq -e '.status == "Accepted"' <<<"$reply" >/dev/null || die 'Apple did not accept the app'
    xcrun stapler staple "$app" >&2
    /usr/sbin/spctl --assess --type execute -v "$app" >&2
fi
ditto -c -k --sequesterRsrc --keepParent "$app" "$output"
