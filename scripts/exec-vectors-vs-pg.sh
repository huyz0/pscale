#!/usr/bin/env bash
# Times the functions of crates/exec/benches/vectors.rs in pgvector and in pscale-exec, per call:
# pgvector over 128 rows kept out of TOAST and read again and again, less the same scans without the
# call: they stay in a core's cache, there as here, so that the functions are timed and not the memory.
# The numbers are provisional on a shared machine; run it with nothing else running.
#   PSCALE_PG17=<conninfo of a server that has pgvector> scripts/exec-vectors-vs-pg.sh
set -euo pipefail
cd "$(dirname "$0")/.."
: "${PSCALE_PG17:?names a Postgres 17, as scripts/pg17-build.sh start prints it}"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
rows=128 # as in the benchmark
times=${TIMES:-200}

calls="l2|v <-> q
ip|v <#> q
cosine|v <=> q
cosines|v <=> v
l1|v <+> q
norm|vector_norm(v)
normalize|l2_normalize(v)
add|v + q
lt|v < q
in|t::vector
out|v::text"

{
  echo "create extension if not exists vector;
  set jit = off; set max_parallel_workers_per_gather = 0;
  set enable_material = off;"
  for dims in 128 768 1536; do
    echo "create temp table v$dims (v vector, q vector, t text);
    alter table v$dims alter v set storage plain;
    insert into v$dims select x, x, x::text from (select array_agg(e)::vector x from
      (select i, round((random() * 2 - 1)::numeric, 4)::real e
        from generate_series(1, $rows) i, generate_series(1, $dims)) e group by i) r;
    vacuum analyze v$dims;"
    while IFS='|' read -r name call; do
      # The query's vector is a constant, as a search's is.
      call=${call//q/(select v from v$dims limit 1)}
      column=v
      [ "$name" = in ] && column=t
      for e in "$column" "$call"; do
        for _ in 1 2 3; do
          echo "\\echo ${name}_$dims"
          echo "explain (analyze, timing off, summary on) select $e from generate_series(1, $times), v$dims;"
        done
      done
    done <<<"$calls"
  done
} >"$tmp/pg.sql"
psql -X -q -A -t -v ON_ERROR_STOP=1 "$PSCALE_PG17" -f "$tmp/pg.sql" >"$tmp/pg.txt"
cargo bench -q -p pscale-exec --bench vectors -- --warm-up-time 0.2 --measurement-time 0.5 \
  --sample-size 10 --output-format bencher >"$tmp/ours.txt"

python3 - "$tmp" "$((rows * times))" <<'P'
import re, sys

tmp, calls = sys.argv[1], int(sys.argv[2])
times, name = {}, None
for line in open(f"{tmp}/pg.txt"):
    m = re.match(r"Execution Time: ([\d.]+) ms", line)
    if m:
        times.setdefault(name, []).append(float(m[1]))
    elif re.fullmatch(r"\w+", line.strip()):
        name = line.strip()
for m in re.finditer(r"vectors/(\w+) .*?([\d,]+) ns/iter", open(f"{tmp}/ours.txt").read()):
    t = times[m[1]]
    theirs = (min(t[3:]) - min(t[:3])) * 1e6 / calls
    ours = int(m[2].replace(",", "")) / 128
    print(f"{m[1]:<14} pgvector {theirs:9.1f} ns  pscale-exec {ours:9.1f} ns  {theirs / ours:5.1f}x")
P
