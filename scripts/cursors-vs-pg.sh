#!/usr/bin/env bash
# SQL cursors, and PREPARE and EXECUTE, against Postgres 17.12 on this machine (M3 tools AC-445):
# the same pgbench scripts, as simple queries, by one client. Prints the server's CPU time for one
# transaction, the best of three runs that take turns, and the ratio; exits 1 if pscale takes more
# anywhere.
#
#   scripts/cursors-vs-pg.sh              every case
#   scripts/cursors-vs-pg.sh execute      one of them
#
# Not a gate: numbers on a shared cloud host are provisional.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
source scripts/lib/vs_pg.sh

for s in postgres pscale; do
  run "$s" "create table t (id int primary key, v int, s text)"
  run "$s" "insert into t select i, i % 100, 'some text ' || i from generate_series(1, 100000) i"
  run "$s" "create table u (id bigint primary key, v int, s text)"
done
run postgres "vacuum analyze t"

# What a session does once, before the first of its transactions.
once='\if :ready = 0
prepare one (int) as select v, s from t where id = $1;
prepare put (bigint, int, text) as insert into u values ($1, $2, $3);
\set ready 1
\endif'
count() { # <how often> <line>
  yes "$2" | head -n "$1"
}
declare -A script=(
  [execute]="$once
\set id random(1, 100000)
execute one (:id);"
  [execute_now]="$once
\set id random(1, 100000)
execute one (:id + length('a'));"
  [execute_insert]="$once
\set n :n + 1
execute put (:n, 5, 'some text');"
  # One round trip of a tool that prepares what it runs once.
  [prepare]="prepare p as select v, s from t where id = 7;
deallocate p;"
  [declare]="begin;
declare c cursor for select * from t where id = 7;
fetch all c;
close c;
commit;"
  [fetch_1]="begin;
declare c no scroll cursor for select * from t;
$(count 100 'fetch c;')
commit;"
  [fetch_1000]="begin;
declare c no scroll cursor for select * from t;
$(count 100 'fetch 1000 c;')
commit;"
  [scroll]="begin;
declare c scroll cursor for select * from t where id <= 20000;
move all c;
$(count 20 'fetch backward 1000 c;')
commit;"
  [hold]="declare c scroll cursor with hold for select * from t where id <= 20000;
$(count 20 'fetch 1000 c;')
close c;"
)
slow=0
printf '%-15s %9s %9s %6s\n' case pg_us ps_us ratio
while read -r name times; do
  [[ -z "${1:-}" || "$1" == "$name" ]] || continue
  echo "${script[$name]}" >"$tmp/script"
  declare -A best=([postgres]=999999999 [pscale]=999999999)
  for turn in 1 2 3; do
    for s in postgres pscale; do
      from="$(ticks "$s")"
      PGPASSWORD=secret "$bin/pgbench" -n -c 1 -t "$times" -D ready=0 -D "n=$((turn * times * 2))" \
        -f "$tmp/script" -h 127.0.0.1 -p "$(port "$s")" -U postgres postgres >"$tmp/out" 2>&1 ||
        { cat "$tmp/out" >&2; exit 2; }
      took=$(($(ticks "$s") - from))
      ((took >= best[$s])) || best[$s]="$took"
    done
  done
  awk -v n="$name" -v t="$times" -v hz="$(getconf CLK_TCK)" -v pg="${best[postgres]}" \
    -v ps="${best[pscale]}" 'BEGIN {
      printf "%-15s %9.1f %9.1f %6.2f\n", n, pg / hz / t * 1e6, ps / hz / t * 1e6, ps / pg
      exit ps > pg }' || slow=1
done <<'CASES'
execute 20000
execute_now 20000
execute_insert 30000
prepare 10000
declare 5000
fetch_1 200
fetch_1000 10
scroll 20
hold 20
CASES
exit "$slow"
