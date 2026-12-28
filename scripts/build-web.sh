#!/usr/bin/env bash
# Builds the browser clients, flat and 3D, into target/web.
# Needs the wasm32-unknown-unknown target and a wasm-bindgen CLI whose version
# matches Cargo.lock.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --profile web -p beamspeak-web -p beamspeak-spatial -p beamspeak-media --target wasm32-unknown-unknown
rm -rf target/web
mkdir -p target/web
for client in beamspeak_web beamspeak-spatial beamspeak_media; do
    wasm-bindgen --target web --no-typescript --remove-name-section --out-dir target/web \
        "target/wasm32-unknown-unknown/web/$client.wasm"
done
cp -r crates/web/static/. crates/desktop/fonts crates/desktop/icons target/web/
# Firefox may use a style sheet from before for the same address, even after an update.
style=$(sha256sum <target/web/style.css | cut -c1-16)
for page in index tower; do
    sed -i "s|href=\"style.css\"|href=\"style.css?$style\"|" "target/web/$page.html"
    grep -q "style.css?$style" "target/web/$page.html"
done
# The service worker keeps these, by what is in them.
files=$(cd target/web && find . -type f ! -name sw.js ! -name '*LICENSE' ! -name OFL.txt ! -name '.*' -printf '%P\n' | LC_ALL=C sort |
    while read -r path; do
        printf '"%s":["%s",%s],' "$path" "$(sha256sum <"$path" | cut -d' ' -f1)" "$(stat -c %s "$path")"
    done)
sed -i "s|^const FILES = {};|const FILES = {${files%,}};|" target/web/sw.js
grep -q '^const FILES = {"' target/web/sw.js
# The server sends these compressed copies to browsers that accept them.
gzip -9 --keep target/web/*.{wasm,js,css} target/web/fonts/*.ttf
echo "built target/web"
