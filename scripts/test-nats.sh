#!/usr/bin/env bash
# Runs the tests of the store against a NATS cluster.
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/nats-cluster.sh
trap stop_nats EXIT
BEAMSPEAK_TEST_NATS=$NATS_URLS cargo test -p beamspeak-store "$@"
