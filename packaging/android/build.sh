#!/usr/bin/env bash
# build.sh VERSION BUILD FILE, in the container.
set -euo pipefail
version=$1 build=$2 file=$3
IFS=. read -r major minor patch <<<"${version%%-*}"
# Has to grow with every release.
code=$((((major * 100 + minor) * 100 + patch) * 10000 + build))
(( code <= 2100000000 )) || { echo 'Android version code exceeds 2100000000' >&2; exit 1; }
tools=$ANDROID_HOME/build-tools/36.0.0
export GRADLE_USER_HOME="$PWD/target/android/gradle"

# The build itself never needs the passwords.
env -u BEAMSPEAK_ANDROID_KEYSTORE_PASSWORD -u BEAMSPEAK_ANDROID_KEY_PASSWORD scripts/build-phone.sh android
(cd apps/android && env -u BEAMSPEAK_ANDROID_KEYSTORE_PASSWORD -u BEAMSPEAK_ANDROID_KEY_PASSWORD ./gradlew --no-daemon :app:assembleRelease "-PbeamspeakVersion=$version" "-PbeamspeakCode=$code")
apk=apps/android/app/build/outputs/apk/release/app-release-unsigned.apk
if [[ ${4:-} == unsigned ]]; then
    cp "$apk" "$file"
else
    release_certificate=e486329e1aa2f187321915164ea2c609074ba9682ed2393d6260378ba269fa1d
    signing=(--ks /keystore --ks-pass env:BEAMSPEAK_ANDROID_KEYSTORE_PASSWORD)
    [[ -z ${BEAMSPEAK_ANDROID_KEY_ALIAS:-} ]] || signing+=(--ks-key-alias "$BEAMSPEAK_ANDROID_KEY_ALIAS")
    [[ -z ${BEAMSPEAK_ANDROID_KEY_PASSWORD:-} ]] || signing+=(--key-pass env:BEAMSPEAK_ANDROID_KEY_PASSWORD)
    "$tools/apksigner" sign "${signing[@]}" --out "$file" "$apk"
    rm -f "$file.idsig"
    "$tools/apksigner" verify --print-certs "$file" | grep -Eq "certificate SHA-256 digest: $release_certificate\$" || {
        echo 'the keystore does not hold the release key' >&2
        exit 1
    }
fi
"$tools/zipalign" -c -P 16 4 "$file"
info=$("$tools/aapt" dump badging "$file")
grep -F "package: name='io.beamspeak' versionCode='$code' versionName='$version'" <<<"$info"
grep -Fx "native-code: 'arm64-v8a' 'x86_64'" <<<"$info"
