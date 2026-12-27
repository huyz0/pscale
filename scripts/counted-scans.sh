#!/usr/bin/env bash
# What it costs a statement that its scans are counted for index suggestions (M11 suggestions AC-628):
# each with pscale.auto_index off and on by turns, in one session, over 300,000 rows in memory. Prints
# the least and the median of each in milliseconds.
#
#   scripts/counted-scans.sh [binary [rounds [names]]]
#
# With no binary it builds this tree's as shipped. By hand, not a gate: numbers of a shared machine
# are provisional.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
. scripts/lib/py.sh
if (($# == 0)); then
  cargo build -q --profile dist -p pscale-node
  set -- ./target/dist/pscale
fi
tmp="$(mktemp -d /var/tmp/pscale-counted.XXXXXX)"
PSCALE_PASSWORD=secret "$1" --data "$tmp/data" --listen 127.0.0.1:6601 --cache-memory 1024 \
  >"$tmp/log" 2>&1 &
server=$!
trap 'kill "$server"; sleep 1; rm -rf "$tmp"' EXIT
sleep 3
py - "${2:-14}" "${3:-}" >"$tmp/in.sql" <<'P'
import sys

rounds, names = int(sys.argv[1]), sys.argv[2].split()
print("""create table t (id int primary key, a int, b int, s text, w timestamp, n numeric);
insert into t select i, i::bigint * 7919 % 1000, i % 90, 's' || i % 1500,
  timestamp '2026-01-01' + i * interval '1 min', i / 7.0 from generate_series(1, 300000) i;
create table f (k int primary key, a int);
insert into f select i, i from generate_series(1, 200) i;
create table short (id int primary key, a int);
insert into short select i, i * 7 % 500 from generate_series(1, 1000) i;
create table u (id int primary key, u uuid, n numeric);
insert into u select i, md5((i % 30000)::text)::uuid, i % 30000 from generate_series(1, 300000) i;
create table g (u uuid, n numeric);
insert into g select md5(i::text)::uuid, i from generate_series(1, 2000) i;
create index on t (b);""")
# A name, how often in a round, and the statement.
shapes = [
    ("int_eq", 1, "select sum(id) from t where a = 7"),
    ("int_eq_and_like", 1, "select sum(id) from t where a = 7 and s like '%1%'"),
    ("range", 1, "select sum(id) from t where a > 900"),
    ("text_eq", 1, "select sum(id) from t where s = 's77'"),
    ("in", 1, "select sum(id) from t where a in (1, 2, 3) and id % 3 = 1"),
    ("all_pass", 1, "select sum(id) from t where a >= 0"),
    ("unserved", 1, "select sum(id) from t where a + 1 = 7"),
    ("no_filter", 1, "select sum(id) from t"),
    ("index_range", 3, "select sum(a) from t where b = 7 and a < 100"),
    ("rescans", 1, "select sum((select count(*) from f g where g.a = f.a)) from f"),
    ("by_key", 60, "select a from t where id = 777"),
    ("numeric", 1, "select count(*) from t where n > 40000"),
    ("join", 1, "select sum(t.id) from t join f on t.a = f.a"),
    ("join_text", 1, "select sum(t.id) from t join (select 's' || a s from f) x on t.s = x.s"),
    ("join_uuid", 1, "select count(*) from u join g on u.u = g.u"),
    ("join_numeric", 1, "select count(*) from u join g on u.n = g.n"),
    ("join_short", 30, "select sum(s.id) from short s join f on s.a = f.a"),
    ("first", 1, "select id from t order by a limit 10"),
    ("first_short", 60, "select id from short order by a limit 10"),
]
for name, times, sql in shapes:
    if names and name not in names:
        continue
    for r in range(rounds):
        for way in ("off", "suggest") if r % 2 else ("suggest", "off"):
            print(f"set pscale.auto_index = {way};\n{sql};\n\\echo == {name} {way}\n\\timing on")
            print(f"{sql};\n" * times + "\\timing off")
P
PGPASSWORD=secret psql -X -q -t -v ON_ERROR_STOP=1 -f "$tmp/in.sql" -o /dev/null \
  "host=127.0.0.1 port=6601 user=postgres dbname=postgres" >"$tmp/out"
py - "$tmp/out" <<'P'
import statistics
import sys

took = {}
for line in open(sys.argv[1]):
    if line.startswith("== "):
        key = tuple(line.split()[1:])
        took.setdefault(key, []).append(0)
    elif line.startswith("Time:"):
        took[key][-1] += float(line.split()[1])
for name in dict.fromkeys(n for n, _ in took):
    off, on = took[name, "off"], took[name, "suggest"]
    (a, b), (c, d) = ((min(t), statistics.median(t)) for t in (off, on))
    print(f"{name:16} off {a:7.3f} {b:7.3f}  on {c:7.3f} {d:7.3f}  {c / a:.2f} {d / b:.2f}")
P
