#!/usr/bin/env bash
# The storage path against Postgres 17 on this machine (docs/milestones/M2/storage/SPEC.md,
# AC-139): 200,000 rows of 100 bytes under an integer key, everything warm, one core each.
#
#   scripts/storage-vs-pg.sh
#
#   files/get            the probe of a primary key index and its heap row, in a nested loop
#   files/absent         the same for keys that are not there
#   files/scan           a sequential scan that reads the column
#   flush/rows           COPY of the rows, binary, into an empty table with a primary key, without
#                        WAL (wal_level=minimal) or fsync
#
# What the pairs do not share: Postgres's reads include its executor's nodes, pscale's are a loop
# over the transaction's reads; COPY parses its rows, writes the heap and builds the index, a flush
# reads rows that are in memory, sorted and committed, and ends before the upload.
#
# Prints Postgres's median of 7 a row, then criterion's times. By hand at a milestone, not the gate:
# wall time on a shared machine is provisional.
set -euo pipefail

cd "$(dirname "$0")/.."
pg="$(dirname "$(scripts/pg17.sh)")"
port="${PSCALE_PG_PORT:-55419}"
data="$(mktemp -d)"
as() { if [ "$(id -u)" = 0 ]; then su nobody -s /bin/sh -c "$*"; else sh -c "$*"; fi; }
[ "$(id -u)" = 0 ] && chown nobody "$data" && chmod -R a+rX "$pg"
as "'$pg/bin/initdb' -D '$data' -E UTF8 --locale=C -U postgres >/dev/null"
opts="-p $port -k /tmp -c fsync=off -c wal_level=minimal -c max_wal_senders=0"
opts="$opts -c shared_buffers=512MB -c jit=off -c max_parallel_workers_per_gather=0"
as "'$pg/bin/pg_ctl' -D '$data' -o '$opts' -l '$data/log' -w start >/dev/null"
trap 'as "'"'$pg/bin/pg_ctl'"' -D '"'$data'"' -m fast stop >/dev/null" || true; rm -rf "$data"' EXIT
q() { psql -h /tmp -p "$port" -U postgres -X -q -v ON_ERROR_STOP=1 "$@"; }

rows=200000
q -c "CREATE TABLE t (k int PRIMARY KEY, v text) WITH (autovacuum_enabled = off)" \
  -c "INSERT INTO t SELECT k * 2, rpad(k::text, 100) FROM generate_series(0, $rows - 1) k" \
  -c "CREATE TABLE probe AS SELECT (k::bigint * 7919 % $rows)::int * 2 AS k
      FROM generate_series(0, $rows - 1) k" \
  -c "VACUUM ANALYZE" -c "COPY t TO '$data/rows' (FORMAT binary)"

# The median of 7 runs of "$2", less that of "$3", in nanoseconds a row.
median() {
  local args=(-c '\timing on') _
  for _ in 1 2 3 4 5 6 7; do args+=(-c "$1"); done
  q "${args[@]}" | sed -n 's/^Time: \([0-9.]*\) ms.*/\1/p' | sort -n | sed -n 4p
}
report() {
  awk -v n="$rows" -v name="$1" -v a="$(median "$2")" -v b="$([ -n "$3" ] && median "$3" || echo 0)" \
    'BEGIN { printf "postgres %-8s %8.1f ns a row\n", name, (a - b) * 1e6 / n }'
}
nested="SET enable_hashjoin = off; SET enable_mergejoin = off; SET enable_memoize = off;"
outer="SELECT count(k) FROM probe"
q -At -c "$nested EXPLAIN SELECT count(t.v) FROM probe JOIN t ON t.k = probe.k" | grep -q "Index Scan using t_pkey" ||
  { echo "storage-vs-pg.sh: the probe does not go through the primary key" >&2; exit 1; }
report get "$nested SELECT count(t.v) FROM probe JOIN t ON t.k = probe.k" "$outer"
report absent "$nested SELECT count(t.v) FROM probe JOIN t ON t.k = probe.k + 1" "$outer"
report scan "SELECT count(v) FROM t" ""
report copy "BEGIN; CREATE TABLE c (k int PRIMARY KEY, v text); COPY c FROM '$data/rows' (FORMAT binary); ROLLBACK" ""

cargo bench -q -p pscale-store --bench files -- --noplot --warm-up-time 1 --measurement-time 3 2>/dev/null | grep -E "time:|thrpt:"
cargo bench -q -p pscale-fold --bench compact -- flush --noplot 2>/dev/null | grep -E "time:|thrpt:"
