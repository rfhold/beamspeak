#!/usr/bin/env bash
# build.sh VERSION BUILD FILE, in the container.
set -euo pipefail
version=$1 build=$2 file=$3
IFS=. read -r major minor patch <<<"$version"
# Has to grow with every release.
code=$((((major * 100 + minor) * 100 + patch) * 10000 + build))
tools=$ANDROID_HOME/build-tools/36.0.0
export GRADLE_USER_HOME=/src/target/android/gradle

scripts/build-phone.sh android
(cd apps/android && ./gradlew --no-daemon :app:assembleRelease "-PbeamspeakVersion=$version" "-PbeamspeakCode=$code")
"$tools/apksigner" sign --ks /key.p12 --ks-pass file:/key.password --out "$file" \
    apps/android/app/build/outputs/apk/release/app-release-unsigned.apk
rm -f "$file.idsig"
"$tools/apksigner" verify --print-certs "$file"
"$tools/zipalign" -c -P 16 4 "$file"
info=$("$tools/aapt" dump badging "$file")
grep -F "package: name='io.beamspeak' versionCode='$code' versionName='$version'" <<<"$info"
grep -Fx "native-code: 'arm64-v8a' 'x86_64'" <<<"$info"
