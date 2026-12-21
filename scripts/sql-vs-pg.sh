#!/usr/bin/env bash
# Times Postgres 17's per-statement parse, analyse and plan for the statements of
# crates/sql/benches/plan.rs (pgbench -S's point read, a three-way join with aggregation,
# a 12-way join) on this machine, the baseline of AC-51 and AC-52: a PL/pgSQL loop running
# EXPLAIN (COSTS OFF) of each statement by EXECUTE (parsed, analysed and planned every time,
# never run) less the same loop on EXPLAIN (COSTS OFF) SELECT 1, best of five, over the same
# schema with pgbench's scale-1 shape. EXPLAIN's text output stays in Postgres's number, so it
# errs in Postgres's favour by that much. The point read is cross-checked by running it
# (EXECUTE, replanned) against its cached static plan.
# Then runs the planner's bench and prints each statement's ratio (Postgres / pscale).
#
#   PSCALE_PG17="host=/tmp/pg17 port=5417 user=postgres dbname=postgres" scripts/sql-vs-pg.sh
#   PSCALE_PG17=... scripts/sql-vs-pg.sh --pg-only    Postgres's side alone
#
# Not a gate: it needs a Postgres 17 server; numbers on a shared cloud host are
# provisional. It creates (and replaces) the pgbench tables and table r in that database.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
conn="${PSCALE_PG17:?set PSCALE_PG17 to a Postgres 17 conninfo}"
command -v psql >/dev/null || { echo "sql-vs-pg.sh: needs psql" >&2; exit 2; }
psql "$conn" -qAt -c 'SHOW server_version' | grep -q '^17\.' ||
  { echo "sql-vs-pg.sh: the server is not Postgres 17" >&2; exit 2; }

psql "$conn" -q >/dev/null <<'SQL'
SET client_min_messages = warning;
DROP TABLE IF EXISTS pgbench_accounts, pgbench_branches, pgbench_tellers, r;
CREATE TABLE pgbench_accounts (aid int PRIMARY KEY, bid int, abalance int, filler char(84));
CREATE TABLE pgbench_branches (bid int PRIMARY KEY, bbalance int, filler char(88));
CREATE TABLE pgbench_tellers (tid int PRIMARY KEY, bid int, tbalance int, filler char(84));
CREATE TABLE r (id int PRIMARY KEY, next int, v text);
INSERT INTO pgbench_branches SELECT 1, 0, '';
INSERT INTO pgbench_tellers SELECT i, 1, 0, '' FROM generate_series(1, 10) i;
INSERT INTO pgbench_accounts SELECT i, 1, 0, '' FROM generate_series(1, 100000) i;
INSERT INTO r SELECT i, i + 1, 'v' FROM generate_series(1, 1000) i;
VACUUM ANALYZE pgbench_accounts, pgbench_branches, pgbench_tellers, r;
SQL

join12="SELECT r0.v FROM r r0"
for i in $(seq 1 11); do join12+=" JOIN r r$i ON r$((i - 1)).next = r$i.id"; done
# name|statement, as the bench names them.
stmts=(
  "plan/point|SELECT abalance FROM pgbench_accounts WHERE aid = 48213"
  "plan/join3_agg|SELECT b.bid, count(*), sum(a.abalance) FROM pgbench_accounts a JOIN pgbench_branches b ON a.bid = b.bid JOIN pgbench_tellers t ON t.bid = b.bid WHERE a.aid < 1000 GROUP BY b.bid ORDER BY 2 DESC LIMIT 10"
  "plan/join12|$join12"
)

# Nanoseconds per statement of parse, analyse and plan: the loop on EXPLAIN of the statement
# less the loop on EXPLAIN of SELECT 1; with "run", EXECUTE of the statement less its static
# plan.
pg_ns() {
  local q="$1" n="$2" how="$3" best=""
  local esc="${q//\'/\'\'}"
  local a b
  if [[ "$how" == run ]]; then
    a="EXECUTE '$esc'"; b="PERFORM 1 FROM ($q) s"
  else
    a="EXECUTE 'EXPLAIN (COSTS OFF) $esc'"; b="EXECUTE 'EXPLAIN (COSTS OFF) SELECT 1'"
  fi
  for _ in 1 2 3 4 5; do
    local ns
    ns=$(psql "$conn" -qAt 2>&1 <<SQL | sed -n 's/.*ns=//p'
SET max_parallel_workers_per_gather = 0;
SET jit = off;
DO \$\$
DECLARE t0 timestamptz; t1 timestamptz; t2 timestamptz;
BEGIN
  FOR i IN 1..100 LOOP $a; $b; END LOOP;
  t0 := clock_timestamp();
  FOR i IN 1..$n LOOP $a; END LOOP;
  t1 := clock_timestamp();
  FOR i IN 1..$n LOOP $b; END LOOP;
  t2 := clock_timestamp();
  RAISE NOTICE 'ns=%', round(extract(epoch FROM (t1 - t0) - (t2 - t1)) * 1e9 / $n);
END \$\$;
SQL
)
    if [[ -z "$best" || "$ns" -lt "$best" ]]; then best="$ns"; fi
  done
  echo "$best"
}

declare -A pg
for s in "${stmts[@]}"; do
  name="${s%%|*}"; q="${s#*|}"
  n=20000; [[ "$name" == plan/join12 ]] && n=1000
  pg[$name]="$(pg_ns "$q" "$n" explain)"
  printf '%-16s postgres %8s ns\n' "$name" "${pg[$name]}"
done
printf '%-16s postgres %8s ns (run, replanned, less its cached plan)\n' plan/point \
  "$(pg_ns "${stmts[0]#*|}" 20000 run)"
[[ "${1:-}" == --pg-only ]] && exit 0

out="$(cargo bench -p pscale-sql --bench plan -- --warm-up-time 1 --measurement-time 5 plan/ 2>&1)"
status=0
for s in "${stmts[@]}"; do
  name="${s%%|*}"
  ours="$(printf '%s\n' "$out" | tr '\n' ' ' | sed 's/front\//\nfront\//g' |
    awk -v n="front/$name" '$1 == n { for (i = 1; i <= NF; i++) if ($i == "time:") {
      v = $(i + 3); u = $(i + 4)
      if (u == "ns") m = 1; else if (u == "µs") m = 1e3; else if (u == "ms") m = 1e6; else m = 1e9
      printf "%d", v * m; exit } }')"
  [[ -n "$ours" ]] || { echo "sql-vs-pg.sh: no bench result for $name" >&2; exit 2; }
  ratio="$(awk -v p="${pg[$name]}" -v o="$ours" 'BEGIN { printf "%.2f", p / o }')"
  printf '%-16s postgres %8s ns  pscale %8s ns  ratio %s\n' "$name" "${pg[$name]}" "$ours" "$ratio"
  awk -v r="$ratio" 'BEGIN { exit !(r < 1) }' && status=1
done
exit "$status"
