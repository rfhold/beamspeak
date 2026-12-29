#!/usr/bin/env bash
# Makes an asset catalog of the icons that all clients share.
set -euo pipefail
cd "$(dirname "$0")/.."
from=../../crates/desktop/icons
out=Resources/Glyphs.xcassets
rm -rf "$out"
mkdir -p "$out"
echo '{"info":{"author":"xcode","version":1}}' >"$out/Contents.json"
for name in mic mic-off phone phone-off captions user users send hash lock message-circle log-out server ellipsis audio-lines paperclip file download play pause x monitor-up video repeat maximize wordmark; do
    set="$out/$name.imageset"
    mkdir "$set"
    sed 's/currentColor/#000000/g' "$from/$name.svg" >"$set/$name.svg"
    cat >"$set/Contents.json" <<END
{"images":[{"filename":"$name.svg","idiom":"universal"}],"info":{"author":"xcode","version":1},"properties":{"preserves-vector-representation":true,"template-rendering-intent":"template"}}
END
done
