#!/usr/bin/env bash
# CREATE MATERIALIZED VIEW, REFRESH, CREATE TABLE AS and what an application does with the rows after it,
# through the whole server and through Postgres 17.12 on this machine: how long psql waits, the median of
# five, or of three above 100,000 rows (M3 matviews AC-557). By hand, about a minute.
#
#   scripts/filled-vs-pg.sh          every shape
#   scripts/filled-vs-pg.sh 1000     those of so many rows
#
# Not a gate: numbers on a shared cloud host are provisional.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
source scripts/lib/vs_pg.sh

median() { sort -n | awk '{ v[NR] = $1 } END { printf "%.2f", v[int((NR + 1) / 2)] }'; }

# The table read, a name for each statement, and the statements.
base="create table t (id int primary key, k int, n numeric(10,2), s text, d timestamp);"
steps=(create refresh concurrently 'refresh, 2 indexes' 'create table as' 'group by' 'refresh group')
printf '%-8s %-22s %9s %9s %6s\n' rows statement 'pscale ms' 'Postgres' ratio
for rows in ${1:-10 1000 100000 300000}; do
  for s in postgres pscale; do
    {
      echo "drop table if exists t cascade; drop table if exists c; $base"
      echo "insert into t select i, i % 1000, i * 0.25, 'some text ' || i, timestamp '2024-01-01' + i * interval '1 minute' from generate_series(1, $rows) i;"
      # Without an object store a server keeps all that was written in memory: large tables only thrice.
      for _ in $(seq $((rows > 100000 ? 3 : 5))); do
        cat <<SQL
\\timing on
create materialized view m as select * from t;
refresh materialized view m;
\\timing off
create unique index on m (id);
\\timing on
refresh materialized view concurrently m;
\\timing off
create index on m (k);
\\timing on
refresh materialized view m;
create table c as select * from t;
create materialized view g as select k, count(*), sum(n) from t group by k;
refresh materialized view g;
\\timing off
drop materialized view m, g; drop table c;
SQL
      done
    } >"$tmp/script"
    PGPASSWORD=secret PGOPTIONS='-c client_min_messages=error' "$bin/psql" -X -q -At -h 127.0.0.1 \
      -v ON_ERROR_STOP=1 -p "$(port "$s")" -U postgres -d postgres -f "$tmp/script" |
      awk '/^Time/ { print $2 }' >"$tmp/times.$s"
  done
  for i in "${!steps[@]}"; do
    pick() { awk -v i="$i" -v n="${#steps[@]}" '(NR - 1) % n == i' "$tmp/times.$1" | median; }
    ours="$(pick pscale)" theirs="$(pick postgres)"
    printf '%-8s %-22s %9s %9s %6s\n' "$rows" "${steps[$i]}" "$ours" "$theirs" \
      "$(awk -v a="$ours" -v b="$theirs" 'BEGIN { printf "%.2f", a / b }')"
  done
done
