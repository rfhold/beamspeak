#!/usr/bin/env bash
# build-phone.sh bindings|android|apple builds what the phone apps share, into
# target/phone. Android needs its NDK, and Apple a Mac with Xcode.
set -euo pipefail
cd "$(dirname "$0")/.."
target=${CARGO_TARGET_DIR:-target}
out=target/phone
lib=libbeamspeak_phone

bindings() {
    local built
    cargo build --locked -p beamspeak-phone --lib
    built="$target/debug/$lib.so"
    if [[ $(uname) == Darwin ]]; then built="$target/debug/$lib.dylib"; fi
    cargo run --locked -p beamspeak-phone --features bindgen --bin beamspeak-bindgen -- generate \
        --library "$built" --language swift --language kotlin --out-dir "$out/bindings" \
        --config crates/phone/uniffi.toml --no-format
}

android() {
    local ndk=${ANDROID_NDK_HOME:-${ANDROID_HOME:?}/ndk/29.0.14206865}
    local bin abi triple name
    bin=$(echo "$ndk"/toolchains/llvm/prebuilt/*/bin)
    export ANDROID_NDK_ROOT=$ndk
    for abi in arm64-v8a:aarch64-linux-android x86_64:x86_64-linux-android; do
        triple=${abi#*:}
        name=${triple//-/_}
        rustup target add "$triple"
        # Memory pages may be of 16 KB on newer phones.
        env "CARGO_TARGET_${name^^}_LINKER=$bin/${triple}26-clang" "AR_$name=$bin/llvm-ar" \
            "CC_$name=$bin/${triple}26-clang" "CXX_$name=$bin/${triple}26-clang++" \
            RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384" CARGO_PROFILE_RELEASE_STRIP=symbols \
            cargo build --locked --release -p beamspeak-phone --lib --target "$triple"
        install -Dm644 "$target/$triple/release/$lib.so" "$out/android/${abi%:*}/$lib.so"
    done
}

apple() {
    local triple
    export IPHONEOS_DEPLOYMENT_TARGET=17.0 OPUS_NO_PKG=1
    for triple in aarch64-apple-ios aarch64-apple-ios-sim; do
        rustup target add "$triple"
        cargo build --locked --release -p beamspeak-phone --lib --target "$triple"
    done
    rm -rf "$out/apple"
    mkdir -p "$out/apple/headers"
    cp "$out/bindings/BeamSpeakCoreFFI.h" "$out/apple/headers/"
    cp "$out/bindings/BeamSpeakCoreFFI.modulemap" "$out/apple/headers/module.modulemap"
    xcodebuild -create-xcframework \
        -library "$target/aarch64-apple-ios/release/$lib.a" -headers "$out/apple/headers" \
        -library "$target/aarch64-apple-ios-sim/release/$lib.a" -headers "$out/apple/headers" \
        -output "$out/apple/BeamSpeakCore.xcframework"
}

case "${1:-}" in
    bindings) bindings ;;
    android) bindings && android ;;
    apple) bindings && apple ;;
    *) echo "usage: $0 bindings|android|apple" >&2; exit 2 ;;
esac
