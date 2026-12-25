#!/usr/bin/env bash
# COPY against Postgres 17.12 on this machine (M3 tools AC-445): the same files read into and
# written from the same tables through psql, in text, CSV and binary. Prints the server's CPU time
# for one row, the best of three runs that take turns, and the ratio; exits 1 if pscale takes more
# anywhere.
#
#   scripts/copy-vs-pg.sh                       every table, format and direction
#   scripts/copy-vs-pg.sh accounts text in      one of them
#
# Both keep their data in a new temporary directory on the same file system and sync the commit.
# What a server does in the second after the statement counts too. Not a gate: numbers on a shared
# cloud host are provisional.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
source scripts/lib/vs_pg.sh
rows="${PSCALE_ROWS:-200000}"

declare -A columns query
# pgbench's.
columns[accounts]="aid int primary key, bid int, abalance int, filler char(84)"
query[accounts]="select i, i % 100, 0, '' from generate_series(1, $rows) i"
columns[numbers]="id bigint primary key, a int, b float8, c numeric(12,2), d date, e timestamp, f bool"
query[numbers]="select i, i % 1000, i / 7.0, (i % 100000) / 100.0, date '2020-01-01' + i % 1000,
  timestamp '2020-01-01' + i * interval '1 minute', i % 3 = 0 from generate_series(1, $rows) i"
columns[words]="id int primary key, name text, note varchar(200)"
query[words]="select i, 'user ' || i || ', the \"first\"', repeat(md5(i::text) || ' ', 4)
  from generate_series(1, $rows) i"

slow=0
printf '%-9s %-6s %-3s %9s %9s %6s\n' table format way pg_ns ps_ns ratio
for table in accounts numbers words; do
  [[ -z "${1:-}" || "$1" == "$table" ]] || continue
  run postgres "create table source_$table (${columns[$table]})"
  run postgres "insert into source_$table ${query[$table]}"
  run postgres "vacuum analyze source_$table"
  for format in text csv binary; do
    [[ -z "${2:-}" || "$2" == "$format" ]] || continue
    run postgres "copy source_$table to stdout (format $format)" >"$tmp/data"
    for way in in out; do
      declare -A best=([postgres]=999999999 [pscale]=999999999)
      for turn in 1 2 3; do
        for s in postgres pscale; do
          t="${table}_${format}_$turn"
          if [[ "$way" == in ]]; then
            run "$s" "create table $t (${columns[$table]})"
            from="$(ticks "$s")"
            run "$s" "copy $t from stdin (format $format)" <"$tmp/data"
            sleep 1
          else
            from="$(ticks "$s")"
            run "$s" "copy $t to stdout (format $format)" >"$tmp/out"
            cmp "$tmp/data" "$tmp/out"
          fi
          took=$(($(ticks "$s") - from))
          ((took >= best[$s])) || best[$s]="$took"
        done
      done
      [[ -z "${3:-}" || "$3" == "$way" ]] || continue
      awk -v t="$table" -v f="$format" -v w="$way" -v n="$rows" -v hz="$(getconf CLK_TCK)" \
        -v pg="${best[postgres]}" -v ps="${best[pscale]}" 'BEGIN {
          printf "%-9s %-6s %-3s %9.0f %9.0f %6.2f\n", t, f, w, pg / hz / n * 1e9, ps / hz / n * 1e9, ps / pg
          exit ps > pg }' || slow=1
    done
  done
done
exit "$slow"
