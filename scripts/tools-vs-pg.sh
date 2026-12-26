#!/usr/bin/env bash
# The catalog queries of twelve tools (crates/gateway/tests/tools/) through the whole server and through
# Postgres 17.12 on this machine: the time of each as psql sees it, the median of its later runs
# (M3 tools AC-445). By hand, a minute.
#
#   scripts/tools-vs-pg.sh          every tool
#   PSCALE_RUNS=40 scripts/tools-vs-pg.sh
#
# Not a gate: numbers on a shared cloud host are provisional.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
. scripts/lib/py.sh
source scripts/lib/vs_pg.sh

lib=scripts/lib/tools_vs_pg.py
sql() { # <server> <psql's arguments>
  local s="$1"
  shift
  PGPASSWORD=secret "$bin/psql" -X -q -h 127.0.0.1 -p "$(port "$s")" -U postgres -d postgres "$@"
}
for s in postgres pscale; do
  py "$lib" schema | sql "$s" -v ON_ERROR_STOP=1 -f -
  sql "$s" -At -c "select relname, oid from pg_class where oid >= 16384 union all
    select 'dboid', oid from pg_database where datname = current_database()" >"$tmp/ids.$s"
  echo "db|postgres" >>"$tmp/ids.$s"
done
run postgres "vacuum analyze"
for tool in $(py "$lib" tools); do
  for s in postgres pscale; do
    py "$lib" script "$tool" "${PSCALE_RUNS:-20}" "$tmp/ids.$s" >"$tmp/script"
    sql "$s" -f "$tmp/script" >"$tmp/$tool.$s" 2>"$tmp/err"
    if [[ -s "$tmp/err" ]]; then
      head -5 "$tmp/err" >&2
      exit 2
    fi
  done
done
py "$lib" report "$tmp"
