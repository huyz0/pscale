#!/usr/bin/env bash
# Interleaved transactions against Postgres 17 (docs/milestones/M2/storage/SPEC.md, AC-137).
#
#   scripts/txn-oracle.sh            re-record the transcripts into a temp dir, fail on any
#                                    difference from crates/store/tests/oracle/, then replay them
#   scripts/txn-oracle.sh --record   re-record crates/store/tests/oracle/ in place
#
# Postgres 17 comes from scripts/pg17.sh. As root it runs as nobody. By hand at a milestone, not
# the gate, which replays what is recorded.
set -euo pipefail

cd "$(dirname "$0")/.."
bin="$(scripts/pg17.sh)"
pg="${bin%/bin}"
port="${PSCALE_PG_PORT:-55418}"
dir=crates/store/tests/oracle

data="$(mktemp -d)"
as() { if [ "$(id -u)" = 0 ]; then su nobody -s /bin/sh -c "$*"; else sh -c "$*"; fi; }
[ "$(id -u)" = 0 ] && chown nobody "$data" && chmod -R a+rX "$pg"
as "'$pg/bin/initdb' -D '$data' -E UTF8 --locale=C -U postgres >/dev/null"
as "'$pg/bin/pg_ctl' -D '$data' -o '-p $port -k /tmp -c fsync=off' -l '$data/log' -w start >/dev/null"
trap 'as "'"'$pg/bin/pg_ctl'"' -D '"'$data'"' -m fast stop >/dev/null" || true; rm -rf "$data"' EXIT

case "${1:-check}" in
  --record) python3 scripts/txn-oracle.py /tmp "$port" "$dir" ;;
  check)
    out="$(mktemp -d)"
    python3 scripts/txn-oracle.py /tmp "$port" "$out"
    diff -r "$dir" "$out"
    rm -rf "$out"
    cargo test -q --release -p pscale-store --test postgres
    ;;
  *) echo "usage: $0 [--record]" >&2; exit 2 ;;
esac
