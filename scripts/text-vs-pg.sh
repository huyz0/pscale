#!/usr/bin/env bash
# portable: no
# Compares reading a text with the configuration `english` with Postgres 17, in instructions per
# text under callgrind (AC-109 of docs/milestones/M10/text/SPEC.md).
#
# Workload: the two texts of crates/text/benches, of about 1.4 kB of prose and 0.9 kB of logs,
# markup, code and several languages.
#   pscale   crates/text/benches/text.rs: tokens, stop words and stems.
#   Postgres `postgres --single`: the function `parsetext`, which does the same, and all of
#            `to_tsvector_byid`, which also sorts what it found into a tsvector.
# pscale is counted as the difference of two runs, so that start-up cancels out.
#
#   scripts/text-vs-pg.sh        exits 1 if pscale needs more than half of parsetext's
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

ok=0
for text in english mixed; do
  python3 - "crates/text/benches/$text.txt" "$N" >"$tmp/run.sql" <<'PY'
import sys
# In single-user mode a statement ends with its line, and \x0a stands for a line's end.
text = open(sys.argv[1]).read().replace("\\", "\\\\").replace("'", "''").replace("\n", "\\n")
print(f"SELECT count(to_tsvector('english', E'{text}' || left(i::text, 0))) FROM generate_series(1, {sys.argv[2]}) i;")
PY
  "${run[@]}" "valgrind --tool=callgrind --callgrind-out-file=$tmp/pg.cg \
    $PG17/bin/postgres --single -D $tmp/data postgres <$tmp/run.sql >/dev/null 2>$tmp/pg.err" ||
    { cat "$tmp/pg.err" >&2; exit 2; }
  if grep -q ERROR "$tmp/pg.err"; then grep -m3 ERROR "$tmp/pg.err" >&2; exit 2; fi
  read -r parse < <(incl "$tmp/pg.cg" parsetext)
  read -r whole < <(incl "$tmp/pg.cg" to_tsvector_byid)
  # Criterion starts processes that end first: the last count is the reader's.
  for n in 100 300; do
    PSCALE_TEXT_LOOP=$text:$n valgrind --tool=callgrind --callgrind-out-file="$tmp/ps$n.cg" \
      "$bin" --bench 2>&1 >/dev/null | sed -n 's/.*Collected : //p' | tail -1 >"$tmp/ps$n"
  done
  [ "$parse" -gt 0 ] || { echo "text-vs-pg.sh: parsetext was not found" >&2; exit 2; }
  ps=$(( ($(cat "$tmp/ps300") - $(cat "$tmp/ps100")) / 200 ))
  printf '%-8s postgres 17: %d (to_tsvector %d)  pscale: %d  ratio %s\n' "$text" $(( parse / N )) \
    $(( whole / N )) "$ps" "$(awk "BEGIN{printf \"%.2f\", $parse / $N / $ps}")"
  [ $(( ps * 2 )) -le $(( parse / N )) ] || ok=1
done
exit $ok
