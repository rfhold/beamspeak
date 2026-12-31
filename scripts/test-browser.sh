#!/usr/bin/env bash
# Browser interop test. Needs Firefox and Node.js 22 or newer. With CHROME,
# shares are also tested in that program.
set -euo pipefail
cd "$(dirname "$0")/.."
node tests/browser/captions.mjs
scripts/build-web.sh
cargo build -q -p beamspeak-accounts -p beamspeak-server -p beamspeak-native --bins --examples
source scripts/virtual-audio.sh
node tests/browser/run.mjs
node tests/browser/tower.mjs
for test in shares screens; do
  env -u CHROME node "tests/browser/$test.mjs"
  if [[ -n ${CHROME:-} ]]; then node "tests/browser/$test.mjs"; fi
done
node tests/browser/accounts.mjs
node tests/browser/update.mjs
