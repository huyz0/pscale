#!/usr/bin/env bash
# The Postgres 17 oracle for the wire front end (docs/milestones/M3/wire/SPEC.md).
#
#   scripts/wire-oracle.sh            replay the recorded transcripts against pscale-wire,
#                                     then psql and pgbench (AC-15) and 1,000 idle
#                                     connections (AC-17)
#   scripts/wire-oracle.sh --record   start Postgres 17 (scripts/pg17.sh), re-record every
#                                     transcript from it, fail if any changed, then replay
#
# Recording needs a non-root user for Postgres: run as root it uses `nobody`.
set -euo pipefail
cd "$(dirname "$0")/.."

record=0
case "${1:-}" in
  --record) record=1 ;;
  "") ;;
  *) echo "usage: $0 [--record]" >&2; exit 2 ;;
esac

if [ "$record" = 1 ]; then
  if [ "$(id -u)" = 0 ]; then
    # Postgres refuses to run as root and runs as nobody, who cannot read root's cache.
    export PSCALE_PG17_DIR=${PSCALE_PG17_DIR:-/var/tmp/pscale/pg-17.9.0}
  fi
  bin=$(scripts/pg17.sh)
  data=$(mktemp -d)
  port=${PSCALE_WIRE_ORACLE_PORT:-54117}
  as=()
  if [ "$(id -u)" = 0 ]; then
    chown nobody "$data"
    as=(runuser -u nobody --)
  fi
  cleanup() { "${as[@]}" "$bin/pg_ctl" -D "$data/d" -m immediate stop >/dev/null 2>&1 || true; rm -rf "$data"; }
  trap cleanup EXIT
  echo secret > "$data/pw"
  chmod 644 "$data/pw"
  "${as[@]}" "$bin/initdb" -D "$data/d" -U postgres --auth=scram-sha-256 --pwfile="$data/pw" -E UTF8 --locale=C \
    --no-instructions >/dev/null
  "${as[@]}" "$bin/pg_ctl" -D "$data/d" -o "-p $port -k $data -c listen_addresses=127.0.0.1" \
    -l "$data/log" -w start >/dev/null
  PSCALE_WIRE_ORACLE_ADDR="127.0.0.1:$port" PSCALE_WIRE_ORACLE_RECORD=1 \
    cargo test -q -p pscale-wire --features testkit --test oracle
  if ! git diff --exit-code --stat -- crates/wire/tests/oracle; then
    echo "wire-oracle: Postgres 17's transcripts changed (above); review the diff" >&2
    exit 1
  fi
  if [ -n "$(git ls-files --others --exclude-standard crates/wire/tests/oracle)" ]; then
    echo "wire-oracle: new transcripts recorded; add them" >&2
    exit 1
  fi
fi

cargo test -q -p pscale-wire --features testkit --test oracle
ulimit -n 4096 2>/dev/null || true
if command -v psql >/dev/null && command -v pgbench >/dev/null; then
  cargo test -q --release -p pscale-wire --features testkit --test clients -- --ignored --nocapture
else
  echo "wire-oracle: psql or pgbench not on PATH; AC-15 not run" >&2
  cargo test -q --release -p pscale-wire --features testkit --test clients -- --ignored --nocapture idle
fi
