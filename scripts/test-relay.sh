#!/usr/bin/env bash
# Tests the voice relay with a real browser. Needs Firefox, Node.js 22 or
# newer and a network connection.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build -q -p beamspeak-relay --examples
source scripts/virtual-audio.sh
node tests/browser/relay.mjs
