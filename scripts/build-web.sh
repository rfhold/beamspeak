#!/usr/bin/env bash
# Builds the browser clients, flat and 3D, into target/web.
# Needs the wasm32-unknown-unknown target and a wasm-bindgen CLI whose version
# matches Cargo.lock.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --profile web -p beamspeak-web -p beamspeak-spatial --target wasm32-unknown-unknown
rm -rf target/web
mkdir -p target/web
for client in beamspeak_web beamspeak-spatial; do
    wasm-bindgen --target web --no-typescript --remove-name-section --out-dir target/web \
        "target/wasm32-unknown-unknown/web/$client.wasm"
done
cp -r crates/web/static/. crates/desktop/fonts crates/desktop/icons target/web/
# The server sends these compressed copies to browsers that accept them.
gzip -9 --keep target/web/*.{wasm,js,css} target/web/fonts/*.ttf
echo "built target/web"
