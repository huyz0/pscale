#!/usr/bin/env bash
# Runs the real-endpoint tests of pscale-blob, pscale-sst and pscale-store (crates/*/tests/endpoint.rs)
# against a RustFS server started here on loopback, then stops it.
#
#   scripts/rustfs.sh                 start RustFS, create the bucket, run the test
#   PSCALE_S3_ENDPOINT=... scripts/rustfs.sh
#                                     run the test against that endpoint instead
#                                     (bucket, region and keys from PSCALE_S3_*)
#
# Not a gate: it needs a RustFS binary (RUSTFS_BIN, default rustfs on PATH or
# /opt/rustfs/bin/rustfs). docs/design/substrate.md says how to install one:
# `cargo +1.98.1 install rustfs --version 1.0.1 --locked`. The keys below are
# throwaway credentials for a server bound to 127.0.0.1 and deleted on exit.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

run_test() {
  cargo test -p pscale-blob --test endpoint real_endpoint -- --nocapture
  cargo test -p pscale-sst --test endpoint -- --nocapture
  cargo test -p pscale-store --test endpoint s3 -- --nocapture
  PSCALE_NODE_STORE="s3://${PSCALE_S3_BUCKET:-pscale}" AWS_ENDPOINT_URL="$PSCALE_S3_ENDPOINT" \
    AWS_REGION="${PSCALE_S3_REGION:-us-east-1}" AWS_ACCESS_KEY_ID="${PSCALE_S3_ACCESS_KEY:-}" \
    AWS_SECRET_ACCESS_KEY="${PSCALE_S3_SECRET_KEY:-}" \
    cargo test -p pscale-node --test files endpoint -- --nocapture
}

if [[ -n "${PSCALE_S3_ENDPOINT:-}" ]]; then
  run_test
  exit
fi

bin="${RUSTFS_BIN:-$(command -v rustfs || echo /opt/rustfs/bin/rustfs)}"
[[ -x "$bin" ]] || { echo "rustfs.sh: no RustFS binary at $bin (set RUSTFS_BIN)" >&2; exit 2; }
command -v curl >/dev/null || { echo "rustfs.sh: needs curl" >&2; exit 2; }

port="${RUSTFS_PORT:-19000}"
key=pscaletest
secret=pscaletestsecret
bucket=pscale-blob
dir="$(mktemp -d)"
log="$dir/rustfs.log"
mkdir -p "$dir/data"

RUSTFS_ACCESS_KEY="$key" RUSTFS_SECRET_KEY="$secret" RUSTFS_CONSOLE_ENABLE=false \
  "$bin" --address "127.0.0.1:$port" "$dir/data" >"$log" 2>&1 &
pid=$!
cleanup() {
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  rm -rf "$dir"
}
trap cleanup EXIT

endpoint="http://127.0.0.1:$port"
for _ in $(seq 1 100); do
  curl -s -o /dev/null "$endpoint/" && break
  kill -0 "$pid" 2>/dev/null || { cat "$log" >&2; echo "rustfs.sh: RustFS exited" >&2; exit 2; }
  sleep 0.2
done

# RustFS answers 503 until its storage is up: retry the bucket creation for up to 20 s.
for _ in $(seq 1 100); do
  status="$(curl -s -o /dev/null -w '%{http_code}' -X PUT --noproxy 127.0.0.1 \
    --aws-sigv4 "aws:amz:us-east-1:s3" --user "$key:$secret" "$endpoint/$bucket")"
  [[ "$status" == 503 ]] || break
  sleep 0.2
done
[[ "$status" == 200 ]] || { cat "$log" >&2; echo "rustfs.sh: create bucket answered $status" >&2; exit 2; }

echo "rustfs.sh: $("$bin" --version 2>/dev/null | head -1) on $endpoint, bucket $bucket"
PSCALE_S3_ENDPOINT="$endpoint" PSCALE_S3_BUCKET="$bucket" PSCALE_S3_REGION=us-east-1 \
  PSCALE_S3_ACCESS_KEY="$key" PSCALE_S3_SECRET_KEY="$secret" NO_PROXY="127.0.0.1,localhost" \
  run_test
