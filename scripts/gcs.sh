#!/usr/bin/env bash
# Runs pscale-blob's and pscale-store's real-endpoint GCS tests (crates/*/tests/endpoint.rs)
# against scripts/gcs-emulator.py started here on loopback, then stops it.
#
#   scripts/gcs.sh                    start the emulator, run the test
#   PSCALE_GCS_BUCKET=... scripts/gcs.sh
#                                     run the test against real GCS instead
#                                     (PSCALE_GCS_SERVICE_ACCOUNT_KEY holds the key
#                                     JSON; without it the instance's account)
#
# Not a gate: the gate runs the same conformance cases against the in-process
# fake. The emulator implements GCS's documented XML API behaviour, so a pass
# here is provisional until a run against GCS itself.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

run_test() {
  cargo test -p pscale-blob --test endpoint gcs -- --nocapture
  cargo test -p pscale-store --test endpoint gcs -- --nocapture
  PSCALE_NODE_STORE="gs://$PSCALE_GCS_BUCKET" STORAGE_EMULATOR_HOST="${PSCALE_GCS_BASE_URL:-}" \
    cargo test -p pscale-node --test files endpoint -- --nocapture
}

if [[ -n "${PSCALE_GCS_BUCKET:-}" ]]; then
  run_test
  exit
fi

port="${GCS_EMULATOR_PORT:-14443}"
python3 scripts/gcs-emulator.py --port "$port" pscale-blob &
pid=$!
trap 'kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true' EXIT
for _ in $(seq 1 50); do
  curl -s --noproxy 127.0.0.1 -o /dev/null "http://127.0.0.1:$port/pscale-blob?list-type=2" && break
  kill -0 "$pid" 2>/dev/null || { echo "gcs.sh: the emulator exited" >&2; exit 2; }
  sleep 0.1
done
echo "gcs.sh: scripts/gcs-emulator.py on http://127.0.0.1:$port"
PSCALE_GCS_BUCKET=pscale-blob PSCALE_GCS_BASE_URL="http://127.0.0.1:$port" \
  NO_PROXY="127.0.0.1,localhost" \
  run_test
