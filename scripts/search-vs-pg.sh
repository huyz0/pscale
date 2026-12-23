#!/usr/bin/env bash
# Times the top 10 of one word, of two words and of a vector over the same 200,000 rows, warm and on
# one core, in Postgres 17 (GIN with ts_rank; pgvector's HNSW) and in pscale-search
# (crates/search/benches/search). Postgres' time is that of the executor alone. The numbers are
# provisional on a shared machine.
#   PSCALE_PG17=<conninfo> scripts/search-vs-pg.sh
# The Postgres needs pgvector: build https://github.com/pgvector/pgvector with its pg_config.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${PSCALE_PG17:?names a Postgres 17, as scripts/pg17-build.sh start prints it}"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

PSCALE_SEARCH_VS_PG=$tmp cargo bench -q -p pscale-search --bench search -- '^vs_pg/' \
  --warm-up-time 0.5 --measurement-time 2 --sample-size 10 --output-format bencher >"$tmp/ours.txt"

python3 -I - "$tmp" <<'P'
import sys

tmp = sys.argv[1]
sql = open(f"{tmp}/pg.sql", "w")
print("""create extension if not exists vector;
set temp_buffers = '2GB';
create temp table raw (id int8, body text, vec vector(64));
\\copy raw from """ + f"'{tmp}/rows.tsv'" + """
create temp table docs as select id, to_tsvector('simple', body) as words, vec from raw;
set maintenance_work_mem = '1GB';
create index on docs using gin (words);
create index on docs using hnsw (vec vector_l2_ops);
vacuum analyze docs;
set jit = off; set max_parallel_workers_per_gather = 0; set work_mem = '256MB';""", file=sql)
explain = "explain (analyze, timing off, summary on) "
for n, line in enumerate(open(f"{tmp}/queries.tsv")):
    kind, what, *exact = line.rstrip("\n").split("\t")
    if kind != "vector":
        q = (f"select id from docs, to_tsquery('simple', '{what}') q where words @@ q "
             "order by ts_rank(words, q) desc limit 10;")
        print(f"\\echo {kind} 0 {n}", *[explain + q] * 3, sep="\n", file=sql)
        continue
    for ef in (10, 20, 40, 80, 160, 320):
        q = f"select id from docs order by vec <-> '{what}' limit 10;"
        print(f"set hnsw.ef_search = {ef};\n\\echo vector {ef} {n}", *[explain + q] * 3, sep="\n", file=sql)
        print("\\echo found", q, "\\echo done", sep="\n", file=sql)
sql.close()
P
psql -X -q -A -t -v ON_ERROR_STOP=1 "$PSCALE_PG17" -f "$tmp/pg.sql" >"$tmp/pg.txt"

python3 -I - "$tmp" <<'P'
import json, re, sys
from collections import defaultdict

tmp = sys.argv[1]
exact = {n: set(json.loads(line.split("\t")[2].replace("{", "[").replace("}", "]")))
         for n, line in enumerate(open(f"{tmp}/queries.tsv")) if line.startswith("vector")}
times, hits, plans, at, found = defaultdict(list), defaultdict(int), defaultdict(set), None, None
for line in open(f"{tmp}/pg.txt"):
    line = line.strip()
    if m := re.fullmatch(r"(one_term|two_terms|vector) (\d+) (\d+)", line):
        at = m[1], int(m[2]), int(m[3])
    elif line in ("found", "done"):
        found = line == "found"
    elif found:
        hits[at[:2]] += int(line) in exact[at[2]]
    elif m := re.match(r"Execution Time: ([\d.]+) ms", line):
        times[at].append(float(m[1]) * 1000)
    elif m := re.search(r"(Seq|Index|Bitmap Index) Scan[^(]*", line):
        plans[at[0]].add(m[0].strip())
per = defaultdict(list)
for (kind, ef, _), took in times.items():
    per[kind, ef].append(min(took))
for (kind, ef), took in per.items():
    recall = f"  recall {hits[kind, ef] / len(took) / 10:.3f} at ef_search {ef}" if kind == "vector" else ""
    print(f"postgres  {kind:<22} {sum(took) / len(took):9.1f} us{recall}")
print("postgres  scans:", {k: sorted(v) for k, v in plans.items()})
for m in re.finditer(r"vs_pg/(\S+) .*?([\d,]+) ns/iter", open(f"{tmp}/ours.txt").read()):
    name, _, recall = m[1].partition("_recall_")
    took = int(m[2].replace(",", "")) / 1000 / 40
    print(f"pscale    {name:<22} {took:9.1f} us" + (f"  recall {int(recall) / 1000:.3f}" if recall else ""))
P
