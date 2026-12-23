#!/usr/bin/env bash
# Reads of rows of many shapes from files against Postgres 17 on this machine, everything warm,
# one core each: the shapes of crates/store/benches/shapes.rs, and the same tables there.
#
#   scripts/store-shapes-vs-pg.sh [name]
#
#   get       the probe of a primary key index and its heap row, in a nested loop
#   absent    the same for keys that are not there
#   range     2,000 index scans of 100 rows each, in a nested loop
#   scan      a sequential scan that reads the column
#
# What the pairs do not share: Postgres's reads include its executor's nodes, pscale's are a loop
# over the transaction's reads. Prints nanoseconds a row, Postgres's the median of 5 runs. By hand,
# not the gate: wall time on a shared machine is provisional.
set -euo pipefail

cd "$(dirname "$0")/.."
only="${1:-}"
pg="$(dirname "$(scripts/pg17.sh)")"
port="${PSCALE_PG_PORT:-55421}"
data="$(mktemp -d)"
as() { if [ "$(id -u)" = 0 ]; then su nobody -s /bin/sh -c "$*"; else sh -c "$*"; fi; }
[ "$(id -u)" = 0 ] && chown nobody "$data" && chmod -R a+rX "$pg"
as "'$pg/bin/initdb' -D '$data' -E UTF8 --locale=C -U postgres >/dev/null"
opts="-p $port -k /tmp -c fsync=off -c shared_buffers=1GB -c work_mem=256MB -c jit=off"
opts="$opts -c max_parallel_workers_per_gather=0 -c max_parallel_maintenance_workers=0"
as "'$pg/bin/pg_ctl' -D '$data' -o '$opts' -l '$data/log' -w start >/dev/null"
trap 'as "'"'$pg/bin/pg_ctl'"' -D '"'$data'"' -m fast stop >/dev/null" || true; rm -rf "$data"' EXIT
q() { psql -h /tmp -p "$port" -U postgres -X -q -v ON_ERROR_STOP=1 "$@"; }

# The median of 5 runs of "$1", in milliseconds.
median() {
  local args=(-c "$nested" -c '\timing on') _
  for _ in 1 2 3 4 5; do args+=(-c "$1"); done
  q "${args[@]}" | sed -n 's/^Time: \([0-9.]*\) ms.*/\1/p' | sort -n | sed -n 3p
}
# report name rows query [query whose time is no part of it]
report() {
  awk -v n="$2" -v name="$1" -v a="$(median "$3")" -v b="$([ -n "${4:-}" ] && median "$4" || echo 0)" \
    'BEGIN { printf "postgres %-22s %8.1f\n", name, (a - b) * 1e6 / n }'
}
nested="SET enable_hashjoin = off; SET enable_mergejoin = off; SET enable_memoize = off;
  SET enable_material = off; SET enable_bitmapscan = off"

while read -r name n width type; do
  [[ "$name" == *"$only"* ]] || continue
  number() { echo "($1)"; }
  [ "$type" = text ] && number() { echo "'customer-' || lpad(($1)::text, 8, '0') || '@mail.example'"; }
  # Half of a value is words that repeat, half digits that do not; it stays in its row if it fits.
  q -c "SET client_min_messages = error; DROP TABLE IF EXISTS s, p" \
    -c "CREATE TABLE s (k $type PRIMARY KEY, v text) WITH (autovacuum_enabled = off)" \
    -c "ALTER TABLE s ALTER v SET STORAGE MAIN" \
    -c "INSERT INTO s SELECT $(number "k * 2"), left(string_agg('city' ||
          lpad((hashint8(k * 1000::bigint + i) & 8191)::text, 4, '0'), ''), $width)
        FROM generate_series(0, $n - 1) k, generate_series(0, $width / 8) i GROUP BY k ORDER BY k" \
    -c "CREATE TABLE p AS SELECT $(number "k") AS k, $(number "k + 1") AS odd, $(number "k + 200") AS e
        FROM (SELECT (random() * ($n - 101))::int * 2 AS k FROM generate_series(1, 100000)) x" \
    -c "VACUUM ANALYZE s, p" -c "SELECT count(v) FROM s" >/dev/null
  plan="$(q -At -c "$nested" -c "EXPLAIN SELECT count(s.v) FROM p JOIN s ON s.k = p.k")"
  grep -q "Index Scan using s_pkey" <<<"$plan" ||
    { echo "store-shapes-vs-pg.sh: the probe does not go through the primary key" >&2; exit 1; }
  report "$name/get" 100000 "SELECT count(s.v) FROM p JOIN s ON s.k = p.k" "SELECT count(k) FROM p"
  report "$name/absent" 100000 "SELECT count(s.v) FROM p JOIN s ON s.k = p.odd" "SELECT count(odd) FROM p"
  report "$name/range" 200000 "SELECT count(s.v) FROM (SELECT * FROM p LIMIT 2000) p
    JOIN s ON s.k >= p.k AND s.k < p.e"
  report "$name/scan" "$n" "SELECT count(v) FROM s"
done <<<"tiny_8b 500000 8 int
small_30b 500000 30 int
row_100b 500000 100 int
text_key_100b 300000 100 text
wide_1k 60000 1000 int
page_7k 8000 7000 int"

cargo bench -q -p pscale-store --bench shapes -- --noplot "$only" 2>/dev/null |
  awk '/^[a-z0-9_]+\/[a-z]+/ { name = $1 }
    /thrpt:/ && name { m = $5 ~ /^M/ ? 1e6 : $5 ~ /^K/ ? 1e3 : 1
      printf "pscale   %-22s %8.1f\n", name, 1e9 / ($4 * m); name = "" }'
