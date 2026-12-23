#!/usr/bin/env bash
# Times pscale-exec's operator suite (crates/exec/benches/ops.rs) on Postgres 17
# on this machine: the same table shape (t: id int8, k int4, g int4, v float8,
# s text; 10^6 rows, crates/exec/src/testgen/suite.rs, about 10% nulls in k, v and s) and the same queries, one
# core (max_parallel_workers_per_gather = 0), warm, the execution time of
# EXPLAIN ANALYZE, best of five, with JIT off and on. Then runs the executor's
# bench and prints each query's ratio (Postgres time / executor time); exits 1
# if any query is slower than Postgres (AC-72).
#
#   PSCALE_PG17="host=/tmp port=5417 user=pg dbname=postgres" scripts/exec-vs-pg.sh
#   PSCALE_PG17=... scripts/exec-vs-pg.sh --pg-only    Postgres's side alone
#
# Not a gate: it needs a Postgres 17 server; numbers on a shared cloud host are
# provisional. It creates (and replaces) table t in that database.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
conn="${PSCALE_PG17:?set PSCALE_PG17 to a Postgres 17 conninfo}"
command -v psql >/dev/null || { echo "exec-vs-pg.sh: needs psql" >&2; exit 2; }
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

psql "$conn" -qAt -c 'SHOW server_version' | grep -q '^17\.' ||
  { echo "exec-vs-pg.sh: the server is not Postgres 17" >&2; exit 2; }

cat >"$tmp/setup.sql" <<'SQL'
SET client_min_messages = warning;
DROP TABLE IF EXISTS t;
SELECT setseed(0.42);
CREATE TABLE t AS SELECT i::int8 AS id,
  CASE WHEN random() < 0.1 THEN NULL ELSE (random() * 999)::int4 END AS k,
  (random() * 999)::int4 AS g,
  CASE WHEN random() < 0.1 THEN NULL ELSE random() END AS v,
  CASE WHEN random() < 0.1 THEN NULL
       ELSE 's' || lpad(((random() * 99999)::int)::text, 5, '0') END AS s
FROM generate_series(0, 999999) i;
VACUUM ANALYZE t;
SQL
psql "$conn" -q -f "$tmp/setup.sql" >/dev/null

# name|query, in the bench's order.
queries=(
  "scan_filter_project|SELECT id, v * 2 FROM t WHERE k < 500"
  "sort_1m|SELECT id, v FROM t ORDER BY v, id"
  "top_100|SELECT id, v FROM t ORDER BY v, id LIMIT 100"
  "group_by_1k|SELECT g, count(*), sum(k), avg(v) FROM t GROUP BY g"
  "group_by_100k|SELECT s, count(*) FROM t GROUP BY s"
  "distinct|SELECT DISTINCT g FROM t"
  "series_1m|SELECT count(*), sum(g) FROM generate_series(1, 1000000) g"
  "unnest|SELECT count(*), sum(x) FROM t, unnest(ARRAY[k, g]) x"
  "path_query|SELECT count(*), count(x) FROM t, jsonb_path_query(jsonb_build_array(k, g), '\$[*] ? (@ < 500)') x"
  "json_each|SELECT count(*), count(x) FROM t, json_each_text(json_build_object('k', k, 'g', g)) x(x)"
  "json_record|SELECT count(*), sum(x.k) FROM t, json_to_record(json_build_object('k', k, 'g', g)) x(k int, g int)"
  "jsonb_record|SELECT count(*), sum(x.k) FROM t, jsonb_to_record(jsonb_build_object('k', k, 'g', g)) x(k int, g int)"
  "jsonb_elements|SELECT count(*), count(x) FROM t, jsonb_array_elements(jsonb_build_array(k, g)) x"
  "array_agg|SELECT g, array_agg(id) FROM t GROUP BY g"
  "array_agg_order|SELECT g, array_agg(id ORDER BY v) FROM t GROUP BY g"
  "string_agg|SELECT g, string_agg(s, ',') FROM t GROUP BY g"
  "string_agg_order|SELECT g, string_agg(s, ',' ORDER BY s) FROM t GROUP BY g"
  "json_agg|SELECT g, json_agg(s) FROM t GROUP BY g"
  "jsonb_agg|SELECT g, jsonb_agg(s) FROM t GROUP BY g"
  "json_object_agg|SELECT g, json_object_agg(id, s) FROM t GROUP BY g"
  "jsonb_object_agg|SELECT g, jsonb_object_agg(id, s) FROM t GROUP BY g"
  "percentile|SELECT g, percentile_cont(0.5) WITHIN GROUP (ORDER BY v) FROM t GROUP BY g"
  "percentile_text|SELECT g, percentile_disc(0.5) WITHIN GROUP (ORDER BY s) FROM t GROUP BY g"
  "mode|SELECT g, mode() WITHIN GROUP (ORDER BY k) FROM t GROUP BY g"
  "rank|SELECT g, rank(0.5) WITHIN GROUP (ORDER BY v) FROM t GROUP BY g"
  "dense_rank|SELECT g, dense_rank(0.5) WITHIN GROUP (ORDER BY v) FROM t GROUP BY g"
  "plain_agg|SELECT count(*), sum(k), avg(v), max(s) FROM t"
  "spread_int|SELECT stddev(k), var_pop(g), bit_xor(k) FROM t"
  "spread_float|SELECT g, stddev(v), corr(v, v) FROM t GROUP BY g"
  "spread_numeric|SELECT stddev(k::numeric) FROM t"
  "hash_join_1m|SELECT count(*) FROM t a JOIN t b ON a.id = b.id"
  "join_fanout|SELECT count(*), sum(b.v) FROM t a JOIN t b ON a.g = b.k WHERE b.id < 1000"
  "semi_join|SELECT count(*) FROM t a WHERE EXISTS (SELECT 1 FROM t b WHERE b.id = a.k)"
  "anti_residual|SELECT count(*) FROM t a WHERE a.id < 200000 AND NOT EXISTS (SELECT 1 FROM t b WHERE b.g = a.g AND b.v > a.v)"
  "anti_never|SELECT count(*) FROM t a WHERE a.id < 20000 AND NOT EXISTS (SELECT 1 FROM t b WHERE b.g = a.g AND b.v > a.v + 1)"
)

declare -A pg
for q in "${queries[@]}"; do
  name="${q%%|*}" sql="${q#*|}" best=""
  for jit in off on; do
    {
      echo "SET max_parallel_workers_per_gather = 0; SET work_mem = '1GB';"
      echo "SET jit = $jit; SET jit_above_cost = 0;"
      echo "SELECT count(*) FROM t;"  # warm the buffers
      for _ in 1 2 3 4 5; do echo "EXPLAIN (ANALYZE, TIMING OFF) $sql;"; done
    } >"$tmp/q.sql"
    ms="$(psql "$conn" -qAt -f "$tmp/q.sql" | sed -n 's/^Execution Time: \([0-9.]*\) ms$/\1/p' | sort -g | head -1)"
    echo "postgres ops/$name jit=$jit best ${ms} ms"
    if [[ -z "$best" ]] || awk "BEGIN{exit !($ms < $best)}"; then best="$ms"; fi
  done
  pg[$name]="$best"
done

[[ "${1:-}" == "--pg-only" ]] && exit
cargo bench -q -p pscale-exec --bench ops -- --output-format bencher 2>/dev/null >"$tmp/bench.txt"
slow=0
for q in "${queries[@]}"; do
  name="${q%%|*}"
  ns="$(sed -n "s|^test ops/$name \.\.\. bench: *\([0-9,]*\) ns/iter.*|\1|p" "$tmp/bench.txt" | tr -d ,)"
  [[ -n "$ns" ]] || { echo "exec-vs-pg.sh: no bench result for ops/$name" >&2; exit 2; }
  ratio="$(awk "BEGIN{printf \"%.2f\", ${pg[$name]} * 1e6 / $ns}")"
  printf 'ops/%-22s postgres %9.1f ms  pscale-exec %9.1f ms  %sx\n' \
    "$name" "${pg[$name]}" "$(awk "BEGIN{print $ns / 1e6}")" "$ratio"
  awk "BEGIN{exit !($ratio < 1)}" && slow=1
done
exit "$slow"
