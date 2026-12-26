#!/usr/bin/env bash
# The Postgres 17 oracle for the server (docs/milestones/M3/server/SPEC.md).
#
#   scripts/server-oracle.sh            replay what was recorded against the server: sessions over
#                                       the wire, Postgres's regression files and isolation specs,
#                                       and psql against the binary; all but psql once more with
#                                       the rows in files of an object store
#   scripts/server-oracle.sh --record   start Postgres 17 (scripts/pg17.sh), re-record all of it,
#                                       fail if anything changed, then replay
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
  bin=$(scripts/pg17.sh)
  data=$(mktemp -d)
  port=${PSCALE_SERVER_ORACLE_PORT:-54118}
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
  # One at a time: each makes the database it records in.
  for t in "gateway --test oracle" "gateway --test regress" "gateway --test isolation" "node --test psql"; do
    # shellcheck disable=SC2086
    PSCALE_PG_ADDR="127.0.0.1:$port" cargo test -q -p pscale-$t -- --ignored --exact record
  done
  if [ -n "$(git status --porcelain -- crates/gateway/tests crates/node/tests)" ]; then
    git status --short -- crates/gateway/tests crates/node/tests >&2
    echo "server-oracle: Postgres 17's answers changed (above); review the diff" >&2
    exit 1
  fi
fi

cargo test -q -p pscale-gateway --test oracle --test regress --test isolation --test tools
cargo test -q -p pscale-node --test psql
# Again with the rows in files, folded at every 64 KiB.
PSCALE_GATEWAY_FILES=65536 cargo test -q -p pscale-gateway --test oracle --test regress --test isolation
