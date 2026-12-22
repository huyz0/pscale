#!/usr/bin/env bash
# Times the functions of crates/exec/benches/funcs.rs, times.rs, draws.rs and formats.rs on
# Postgres 17 and on pscale-exec, per call: Postgres over a million rows, less the same scan without the call. The numbers are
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
encode|encode(b, '\''base64'\'')|b
ts_pl_interval|s + v|s
tstz_pl_day|z + interval '\''1 day'\''|z
ts_mi|s - timestamp '\''2000-01-01'\''|s
interval_mul|v * 1.5|v
at_zone|z at time zone '\''Asia/Tokyo'\''|z
extract_hour|extract(hour from s)|s
extract_epoch|extract(epoch from z)|z
part_dow|date_part('\''dow'\'', s)|s
part_week|date_part('\''week'\'', s)|s
trunc_hour|date_trunc('\''hour'\'', s)|s
trunc_day_tz|date_trunc('\''day'\'', z)|z
trunc_month|date_trunc('\''month'\'', s)|s
date_bin|date_bin('\''15 minutes'\'', s, '\''2000-01-01'\'')|s
age|age(s, '\''2000-01-01'\'')|s
tstz_date|z::date|z
ts_tstz|s::timestamptz|s
tstz_out|z::text|z
tstz_in|st::timestamptz|st
interval_out|v::text|v
interval_in|vt::interval|vt
random|random()|1
random_int|random(1, 1000)|1
random_numeric|random(0, 999.99)|1
uuid|gen_random_uuid()|1
clock|clock_timestamp()|1
char_int|to_char(i, '\''000000'\'')|i
char_float|to_char(f, '\''99,999.99'\'')|f
char_price|to_char(n, '\''FM99,999.00'\'')|n
char_day|to_char(z, '\''YYYY-MM-DD'\'')|z
char_time|to_char(z, '\''YYYY-MM-DD HH24:MI:SS'\'')|z
char_words|to_char(z, '\''FMDay, DD Mon YYYY'\'')|z
to_number|to_number(nt, '\''99G999D99'\'')|nt
to_date|to_date(zt, '\''YYYY-MM-DD'\'')|zt
to_timestamp|to_timestamp(zt, '\''YYYY-MM-DD HH24:MI:SS'\'')|zt'

{
  echo "set timezone = 'America/New_York';
  create temp table fb as select (i * 7919 % 100003)::int4 as i,
    (i * 7919 % 100003) / 64.0::float8 as f, ((i * 7919 % 100003) / 100.0)::numeric(12,2) as n,
    format('Row %s of the TABLE, %s', i * 7919 % 100003, i % 97) as t,
    format('Row %s of the TABLE, %s', i * 7919 % 100003, i % 97)::bytea as b, format('name_%s', i * 7919 % 100003) as w,
    s, s at time zone 'UTC' as z, v,
    to_char((i * 7919 % 100003) / 100.0, 'FM99,999.00') as nt, to_char(s at time zone 'UTC', 'YYYY-MM-DD HH24:MI:SS') as zt, (s at time zone 'UTC')::text as st, v::text as vt
    from generate_series(0, $((rows - 1))::int8) i,
    lateral (select i * 7919 % 100003 as n) n,
    lateral (select timestamp '2000-01-01' + n * 7654.321987 * interval '1 second' as s,
      make_interval(months => (n % 30)::int, days => (n % 40)::int, secs => n * 1.234567) as v) x;
  analyze fb; set jit = off; set max_parallel_workers_per_gather = 0;"
  while IFS='|' read -r name call column; do
    for e in "$column" "$call"; do
      # The best of three.
      for _ in 1 2 3; do echo "\\echo $name"; echo "explain (analyze, timing off, summary on) select $e from fb;"; done
    done
  done <<<"$calls"
} >"$tmp/pg.sql"
psql -X -q -A -t "$PSCALE_PG17" -f "$tmp/pg.sql" >"$tmp/pg.txt"
cargo bench -q -p pscale-exec --bench funcs --bench times --bench draws \
  --bench formats -- --warm-up-time 0.3 --measurement-time 0.7 \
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
    print(f"{m[1]:<14} postgres {theirs:7.1f} ns  pscale-exec {ours:7.1f} ns  {theirs / ours:5.1f}x")
P
