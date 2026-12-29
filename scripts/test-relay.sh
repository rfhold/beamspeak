#!/usr/bin/env bash
# Tests the relay with a real browser. Needs Firefox, Node.js 22 or newer, a
# network connection and the built web client. With CHROME, shares are also
# tested in that program.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build -q -p beamspeak-relay --examples
source scripts/virtual-audio.sh
node tests/browser/relay.mjs
env -u CHROME node tests/browser/sharing.mjs
if [[ -n ${CHROME:-} ]]; then node tests/browser/sharing.mjs; fi
