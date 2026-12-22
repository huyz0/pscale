#!/usr/bin/env bash
# Times the functions of crates/exec/benches/funcs.rs on Postgres 17 and on pscale-exec, per
# call: Postgres over a million rows, less the same scan without the call. The numbers are
# provisional on a shared machine; run it with nothing else running.
#   PSCALE_PG17=<conninfo> scripts/exec-funcs-vs-pg.sh
set -euo pipefail
cd "$(dirname "$0")/.."
: "${PSCALE_PG17:?names a Postgres 17, as scripts/pg17-build.sh start prints it}"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
rows=1000000

calls='abs|abs(i)|i
sqrt|sqrt(f)|f
floor|floor(f)|f
exp|exp(f / 1e4)|f
round|round(n, 1)|n
to_hex|to_hex(i)|i
lower|lower(t)|t
length|length(t)|t
substr|substr(t, 5, 6)|t
left|left(t, 8)|t
btrim|btrim(t)|t
strpos|strpos(t, '\''TABLE'\'')|t
replace|replace(t, '\''the'\'', '\''a'\'')|t
split_part|split_part(t, '\'' '\'', 3)|t
lpad|lpad(t, 40)|t
reverse|reverse(t)|t
translate|translate(t, '\''abc'\'', '\''xyz'\'')|t
translate_case|translate(t, '\''abcdefghijklmnopqrstuvwxyz'\'', '\''ABCDEFGHIJKLMNOPQRSTUVWXYZ'\'')|t
concat|concat(t, i)|t
format|format('\''%s-%s'\'', t, i)|t
format_ident|format('\''%I=%L'\'', w, i)|w
quote_ident|quote_ident(w)|w
md5|md5(t)|t
sha256|sha256(b)|b
encode|encode(b, '\''base64'\'')|b'

{
  echo "create temp table fb as select (i * 7919 % 100003)::int4 as i,
    (i * 7919 % 100003) / 64.0::float8 as f, ((i * 7919 % 100003) / 100.0)::numeric(12,2) as n,
    format('Row %s of the TABLE, %s', i * 7919 % 100003, i % 97) as t,
    format('Row %s of the TABLE, %s', i * 7919 % 100003, i % 97)::bytea as b, format('name_%s', i * 7919 % 100003) as w
    from generate_series(0, $((rows - 1))::int8) i;
  analyze fb; set jit = off; set max_parallel_workers_per_gather = 0;"
  while IFS='|' read -r name call column; do
    for e in "$column" "$call"; do
      # The best of three.
      for _ in 1 2 3; do echo "\\echo $name"; echo "explain (analyze, timing off, summary on) select $e from fb;"; done
    done
  done <<<"$calls"
} >"$tmp/pg.sql"
psql -X -q -A -t "$PSCALE_PG17" -f "$tmp/pg.sql" >"$tmp/pg.txt"
cargo bench -q -p pscale-exec --bench funcs -- --warm-up-time 0.3 --measurement-time 0.7 \
  --sample-size 20 --output-format bencher >"$tmp/ours.txt"

python3 - "$tmp" "$rows" <<'P'
import re, sys

tmp, rows = sys.argv[1], int(sys.argv[2])
times, name = {}, None
for line in open(f"{tmp}/pg.txt"):
    m = re.match(r"Execution Time: ([\d.]+) ms", line)
    if m:
        times.setdefault(name, []).append(float(m[1]))
    elif re.fullmatch(r"\w+", line.strip()):
        name = line.strip()
for m in re.finditer(r"funcs/(\w+) .*?([\d,]+) ns/iter", open(f"{tmp}/ours.txt").read()):
    t = times[m[1]]
    theirs = (min(t[3:]) - min(t[:3])) * 1e6 / rows
    ours = int(m[2].replace(",", "")) / 2048
    print(f"{m[1]:<11} postgres {theirs:7.1f} ns  pscale-exec {ours:7.1f} ns  {theirs / ours:5.1f}x")
P
