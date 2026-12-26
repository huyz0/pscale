#!/usr/bin/env bash
# DROP TABLE of a table with two indexes, small and large, through the whole server and through Postgres
# 17.12 on this machine: how long psql waits, the least and the median of ten (M2 dropped AC-516). By
# hand, half a minute.
#
# Not a gate: numbers on a shared cloud host are provisional.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
source scripts/lib/vs_pg.sh

printf '%-8s %-9s %s\n' rows server 'ms: least, median'
for rows in 0 1000 200000; do
  for s in postgres pscale; do
    for _ in $(seq 10); do
      echo "drop table if exists t;"
      echo "create table t (id int primary key, u int, s text);"
      echo "create index on t (u);"
      echo "insert into t select i, i, 'some text ' || i from generate_series(1, $rows) i;"
      printf '\\timing on\ndrop table t;\n\\timing off\n'
    done >"$tmp/script"
    PGPASSWORD=secret PGOPTIONS='-c client_min_messages=error' "$bin/psql" -X -q -At -h 127.0.0.1 \
      -p "$(port "$s")" -U postgres -d postgres -f "$tmp/script" | awk '/^Time/ { print $2 }' | sort -n |
      awk -v rows="$rows" -v s="$s" '{ v[NR] = $1 }
        END { printf "%-8s %-9s %.2f, %.2f\n", rows, s, v[1], v[int((NR + 1) / 2)] }'
  done
done
