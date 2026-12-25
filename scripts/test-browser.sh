#!/usr/bin/env bash
# Browser interop test. Needs Firefox and Node.js 22 or newer.
set -euo pipefail
cd "$(dirname "$0")/.."
scripts/build-web.sh
cargo build -q -p beamspeak-accounts -p beamspeak-server -p beamspeak-native --bins --examples
source scripts/virtual-audio.sh
node tests/browser/run.mjs
node tests/browser/tower.mjs
node tests/browser/accounts.mjs
node tests/browser/update.mjs
