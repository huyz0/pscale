#!/usr/bin/env bash
# TRUNCATE of a table with three indexes, after a few rows and after many, through the whole server and
# through Postgres 17.12 on this machine: how long psql waits, the median of ten (M3 tools AC-447), and
# for the first read of the table after it. By hand, half a minute.
#
# Not a gate: numbers on a shared cloud host are provisional.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
source scripts/lib/vs_pg.sh

median() { sort -n | awk '{ v[NR] = $1 } END { printf "%.2f", v[int((NR + 1) / 2)] }'; }

printf '%-8s %-9s %s\n' rows server 'ms: TRUNCATE, next read'
for rows in 0 10 300 5000 100000; do
  for s in postgres pscale; do
    {
      echo "drop table if exists t;"
      echo "create table t (id int primary key, u int, s text);"
      echo "create index on t (u); create index on t (s);"
      for _ in $(seq 10); do
        echo "insert into t select i, i, 'some text ' || i from generate_series(1, $rows) i;"
        printf '\\timing on\ntruncate t;\nselect 1 from t where id = 1;\n\\timing off\n'
      done
    } >"$tmp/script"
    PGPASSWORD=secret PGOPTIONS='-c client_min_messages=error' "$bin/psql" -X -q -At -h 127.0.0.1 \
      -p "$(port "$s")" -U postgres -d postgres -f "$tmp/script" | awk '/^Time/ { print $2 }' >"$tmp/times"
    printf '%-8s %-9s %s, %s\n' "$rows" "$s" "$(awk 'NR % 2 == 1' "$tmp/times" | median)" \
      "$(awk 'NR % 2 == 0' "$tmp/times" | median)"
  done
done
