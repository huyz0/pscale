#!/usr/bin/env bash
# Times the patterns of crates/regex/benches/regex.rs on Postgres 17 and on
# pscale-regex, per line: Postgres over 200,000 of the same lines, less the
# scan. The numbers are provisional on a shared machine.
#   PSCALE_PG17=<conninfo> scripts/regex-vs-pg.sh
set -euo pipefail
cd "$(dirname "$0")/.."
: "${PSCALE_PG17:?names a Postgres 17, as scripts/pg17-build.sh start prints it}"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

calls='literal|s ~ '\''mail42'\''
class|s ~ '\''[0-9]{4}\.html'\''
anchored|s ~ '\''^user1[0-9]+@'\''
branches|s ~ '\''mail1|mail2|html 404'\''
end|s ~ '\''5$'\''
icase|s ~* '\''INDEX/9'\''
backref|s ~ '\''(\d)\1\1\1'\''
ahead|s ~ '\''\d+(?=\.html 200 4)'\''
behind|s ~ '\''(?<=index/)9'\''
word|s ~ '\''\mGET\M'\''
many_states|s ~ '\''[a-q][^u-z]{13}x'\''
where|regexp_instr(s, '\''@(\w+)\.example'\'') > 0
group|regexp_substr(s, '\''@(\w+)\.example'\'', 1, 1, '\'\'', 1) > '\'\''
groups|regexp_match(s, '\''@(\w+)\.example.*/(\d+)\.html'\'') is null'
{
  echo "create temp table lines as select format('user%s@mail%s.example.com GET /index/%s.html 200 %s',
    i * 7919 % 100000, i % 97, i * 31 % 1000, i * 13 % 5000) as s from generate_series(1, 200000::int8) i;
  analyze lines; set jit = off; set max_parallel_workers_per_gather = 0;"
  while IFS='|' read -r name call; do
    for e in "s <> 'x'" "$call"; do
      for _ in 1 2 3; do echo "\\echo $name"; echo "explain (analyze, timing off, summary on) select from lines where $e;"; done
    done
  done <<<"$calls"
} >"$tmp/pg.sql"
psql -X -q -A -t "$PSCALE_PG17" -f "$tmp/pg.sql" >"$tmp/pg.txt"
cargo bench -q -p pscale-regex --bench regex -- '^regex/' --warm-up-time 0.3 --measurement-time 0.5 \
  --sample-size 20 --output-format bencher >"$tmp/ours.txt"

python3 -I - "$tmp" <<'P'
import re, sys

times, name = {}, None
for line in open(f"{sys.argv[1]}/pg.txt"):
    if m := re.match(r"Execution Time: ([\d.]+) ms", line):
        times.setdefault(name, []).append(float(m[1]))
    elif re.fullmatch(r"\w+", line.strip()):
        name = line.strip()
for m in re.finditer(r"regex/(\w+) .*?([\d,]+) ns/iter", open(f"{sys.argv[1]}/ours.txt").read()):
    if t := times.get(m[1]):
        theirs = (min(t[3:]) - min(t[:3])) * 1e6 / 200_000
        ours = int(m[2].replace(",", "")) / 1000
        print(f"{m[1]:<12} postgres {theirs:7.0f} ns  pscale-regex {ours:6.0f} ns  {theirs / ours:5.1f}x")
P
