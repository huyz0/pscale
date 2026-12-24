#!/usr/bin/env bash
# portable: no
# Compares text search functions with Postgres 17, in instructions per call under callgrind
# (AC-109 of docs/milestones/M10/text/SPEC.md).
#
# Workload: the two texts of crates/text/benches, of about 1.4 kB of prose and 0.9 kB of logs,
# markup, code and several languages.
#   english, mixed   to_tsvector('english', text); at most half of Postgres's.
#   word, words, phrase, rank, covers
#                    a query and the first text's vector: @@ with one word, three words, a phrase;
#                    ts_rank and ts_rank_cd of the three words; at most Postgres's.
# pscale is crates/text/benches/text.rs, counted as the difference of two runs, so that start-up
# cancels out. Postgres is `postgres --single`, the function that SQL calls and what it calls.
#
#   scripts/text-vs-pg.sh        exits 1 if one takes more than that
#
# Needs valgrind and Postgres 17 at $PG17 (default /opt/pg17, scripts/pg17-build.sh). As
# root it runs Postgres as the unprivileged user `pgo`.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
PG17=${PG17:-/opt/pg17}
N=200
command -v valgrind >/dev/null || { echo "text-vs-pg.sh: needs valgrind" >&2; exit 2; }
"$PG17/bin/postgres" --version | grep -q ' 17\.' ||
  { echo "text-vs-pg.sh: $PG17 is not Postgres 17" >&2; exit 2; }
tmp="$(mktemp -d /tmp/text-vs-pg.XXXXXX)"
trap 'rm -rf "$tmp"' EXIT
chmod 755 "$tmp"
run=(bash -c)
if [ "$(id -u)" = 0 ]; then
  id pgo >/dev/null 2>&1 || useradd -m pgo
  chown pgo "$tmp"
  run=(su pgo -c)
fi

# Inclusive instructions of the function of this name.
incl() { # file function
  callgrind_annotate --inclusive=yes --threshold=100 "$1" 2>/dev/null | python3 -c '
import re, sys
total = 0
for line in sys.stdin:
    m = re.match(r"\s*([\d,]+) \([^)]*\)\s+\S*?:(.*) \[", line)
    if m and m.group(2) == sys.argv[1]:
        total += int(m.group(1).replace(",", ""))
print(total)' "$2"
}

"${run[@]}" "$PG17/bin/initdb -D $tmp/data -U postgres --no-locale -E UTF8 >/dev/null 2>&1"
bin="$(cargo bench -q -p pscale-text --bench text --no-run --message-format=json 2>/dev/null |
  python3 -c 'import json,sys
for l in sys.stdin:
    m = json.loads(l)
    if m.get("reason") == "compiler-artifact" and m["target"]["name"] == "text" and m.get("executable"):
        print(m["executable"])')"

sql() { # name
  python3 - "$1" "$N" <<'PY'
import sys
name, n = sys.argv[1:]
def text(name):
    # In single-user mode a statement ends with its line, and \x0a stands for a line's end.
    text = open(f"crates/text/benches/{name}.txt").read()
    return text.replace("\\", "\\\\").replace("'", "''").replace("\n", "\\n")
WORDS = "streets & harbour & warehouses"
QUERIES = {"word": ("streets", "v @@ q"), "words": (WORDS, "v @@ q"),
           "phrase": ("narrow <-> brick <-> houses", "v @@ q"),
           "rank": (WORDS, "ts_rank(v, q)"), "covers": (WORDS, "ts_rank_cd(v, q)")}
if name in QUERIES:
    query, call = QUERIES[name]
    print(f"WITH d AS MATERIALIZED (SELECT to_tsvector('english', E'{text('english')}') v, "
          f"to_tsquery('english', '{query}') q) SELECT count({call}) FROM d, generate_series(1, {n})")
else:
    print(f"SELECT count(to_tsvector('english', E'{text(name)}' || left(i::text, 0))) "
          f"FROM generate_series(1, {n}) i")
PY
}

compare() { # name, the function in Postgres, how many times ours has to fit into it
  "${run[@]}" "valgrind --tool=callgrind --callgrind-out-file=$tmp/$1.cg \
    $PG17/bin/postgres --single -D $tmp/data-$1 postgres <$tmp/$1.sql >/dev/null 2>$tmp/$1.err" ||
    { cat "$tmp/$1.err" >&2; return 2; }
  if grep -q ERROR "$tmp/$1.err"; then grep -m3 ERROR "$tmp/$1.err" >&2; return 2; fi
  local pg ps n
  pg=$(incl "$tmp/$1.cg" "$2")
  # Criterion starts processes that end first: the last count is the loop's.
  for n in 100 300; do
    PSCALE_TEXT_LOOP=$1:$n valgrind --tool=callgrind --callgrind-out-file="$tmp/$1.$n.cg" \
      "$bin" --bench 2>&1 >/dev/null | sed -n 's/.*Collected : //p' | tail -1 >"$tmp/$1.$n"
  done
  [ "$pg" -gt 0 ] || { echo "text-vs-pg.sh: $2 was not found" >&2; return 2; }
  ps=$(( ($(cat "$tmp/$1.300") - $(cat "$tmp/$1.100")) / 200 ))
  printf '%-8s postgres 17: %d  pscale: %d  ratio %s\n' "$1" $(( pg / N )) "$ps" \
    "$(awk "BEGIN{printf \"%.2f\", $pg / $N / $ps}")"
  [ $(( ps * $3 )) -le $(( pg / N )) ]
}

# Postgres runs one server for each data directory, so that these go side by side.
names=(english mixed word words phrase rank covers)
functions=(to_tsvector_byid to_tsvector_byid ts_match_vq ts_match_vq ts_match_vq ts_rank_tt ts_rankcd_tt)
times=(2 2 1 1 1 1 1)
jobs=()
for i in "${!names[@]}"; do
  sql "${names[i]}" >"$tmp/${names[i]}.sql"
  "${run[@]}" "cp -r $tmp/data $tmp/data-${names[i]}"
  compare "${names[i]}" "${functions[i]}" "${times[i]}" &
  jobs+=($!)
  [ $(( i % 3 )) -lt 2 ] || wait "${jobs[@]}" || true
done
worst=0
for job in "${jobs[@]}"; do
  wait "$job" || { code=$?; [ "$code" -le "$worst" ] || worst=$code; }
done
exit $worst
