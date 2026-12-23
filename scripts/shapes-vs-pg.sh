#!/usr/bin/env bash
# Times the statements of crates/sql/benches/shapes/shapes.sql on Postgres 17 and on
# pscale-exec, over the same rows, and prints the ratios, the lowest first. Numbers are
# provisional on a shared machine; run it with nothing else running.
#   PSCALE_PG17=<conninfo> scripts/shapes-vs-pg.sh
# PSCALE_ONLY is a pattern of the names to run, such as 'jsonb?_.*'; all by default.
# PSCALE_PG_TIMES names a file that keeps Postgres's times: they are read from it where it has them.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
only="^(${PSCALE_ONLY:-.*})\$"
keep=${PSCALE_PG_TIMES:-$tmp/pg.txt}
touch "$keep"

grep -v '^--' crates/sql/benches/shapes/shapes.sql | awk -F'|' -v only="$only" \
  'FILENAME != "-" { have[$1]; next } $1 ~ only && !($1 in have)' <(sed 's/ /|/' "$keep") - >"$tmp/todo"
if [ -s "$tmp/todo" ]; then
  : "${PSCALE_PG17:?names a Postgres 17, as scripts/pg17-build.sh start prints it}"
  psql=(psql -X -q -A -t -v ON_ERROR_STOP=1)
  "${psql[@]}" "$PSCALE_PG17" -c 'drop database if exists shapes' -c 'create database shapes'
  chmod 755 "$tmp"
  PSCALE_SHAPES_DUMP="$tmp" cargo bench -q -p pscale-sql --bench shapes
  "${psql[@]}" "$PSCALE_PG17 dbname=shapes" -f "$tmp/load.sql"
  {
    echo "set max_parallel_workers_per_gather = 0; set work_mem = '2GB'; set jit = off;"
    # Hint bits and shared buffers first.
    for t in facts strings wide small medium large; do echo "select count(*) from $t where id is null;" | sed 's/wide where id/wide where c0/'; done
    while IFS= read -r line; do
      echo "\\echo ${line%%|*}"
      # The best of four.
      for _ in 1 2 3 4; do echo "explain (analyze, timing off, summary on) ${line#*|};"; done
    done <"$tmp/todo"
  } >"$tmp/run.sql"
  "${psql[@]}" "$PSCALE_PG17 dbname=shapes" -f "$tmp/run.sql" | awk '
    /^Execution Time: / { if (!(name in best) || $3 < best[name]) best[name] = $3; next }
    /^[a-z0-9_]+$/ { name = $1 }
    END { for (n in best) print n, best[n] }' >>"$keep"
fi
names=$(grep -v '^--' crates/sql/benches/shapes/shapes.sql | awk -F'|' -v only="$only" \
  '$1 ~ only { printf "%s%s", comma, $1; comma = "," }')
PSCALE_SHAPES_BEST="$names" cargo bench -q -p pscale-sql --bench shapes >"$tmp/ours.txt"
awk '
  NR == FNR { pg[$1] = $2; next }
  { printf "%.3f %-20s postgres %8.2f ms  pscale %8.2f ms  %6.2fx\n", pg[$1] / $2, $1, pg[$1], $2, pg[$1] / $2 }
' "$keep" "$tmp/ours.txt" | sort -n | cut -d' ' -f2-
