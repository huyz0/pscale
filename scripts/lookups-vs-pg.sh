#!/usr/bin/env bash
# Index scans and joins by key through the server, against Postgres 17 on this machine: the CPU
# time and the wall time of a query, one session, everything warm, the best of some rounds that
# take turns.
#
#   scripts/lookups-vs-pg.sh [rounds] [name=binary ..]
#   PSCALE_ROWS=memory scripts/lookups-vs-pg.sh        without an object store: no files
#   PSCALE_SHAPES=shares scripts/lookups-vs-pg.sh      an index's values with ever more of the rows
#   PSCALE_SHAPES=subqueries scripts/lookups-vs-pg.sh  subqueries that run for each row
#   PSCALE_SHAPES=covered scripts/lookups-vs-pg.sh     queries that read no more than an index holds
#   PSCALE_SHAPES=tenants scripts/lookups-vs-pg.sh     joins within one tenant's rows, by keys that begin with it
#   PSCALE_SHAPES=learned scripts/lookups-vs-pg.sh     joins whose order hangs on what filters keep, each also
#                                                      without what earlier runs counted (`_off`)
#
# With no binary it builds this tree's as shipped (some six minutes on four cores); two of them, of
# before and after a change, are compared in one run. A million rows of 100 bytes lie in files of
# scripts/gcs-emulator.py, but for the last few megabytes. By hand, not a gate: numbers of a shared
# machine are provisional.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
rounds="${1:-3}"
shift || true
if (($# == 0)); then
  cargo build -q --profile dist -p pscale-node
  set -- pscale=./target/dist/pscale
fi
bin="$(scripts/pg17.sh 2>/dev/null)"

tmp="$(mktemp -d /var/tmp/pscale-lookups.XXXXXX)"
chmod 755 "$tmp"
pids=()
stop() {
  kill "${pids[@]}" 2>/dev/null || true
  sleep 1
  rm -rf "$tmp"
}
trap stop EXIT

declare -A pid port
names=(postgres)
as=(env)
mkdir "$tmp/postgres"
if [[ "$(id -u)" == 0 ]]; then
  as=(setpriv --reuid=nobody --regid="$(id -g nobody)" --clear-groups)
  chown nobody "$tmp/postgres"
fi
"${as[@]}" "$bin/initdb" -D "$tmp/postgres" -U postgres -A trust --locale=C.UTF-8 -E UTF8 >/dev/null
"${as[@]}" "$bin/postgres" -D "$tmp/postgres" -p 6500 -k '' -c shared_buffers=1GB -c jit=off \
  -c max_parallel_workers_per_gather=0 >"$tmp/postgres.log" 2>&1 &
pid[postgres]=$! port[postgres]=6500
pids+=($!)

if [[ "${PSCALE_ROWS:-files}" == files ]]; then
  python3 scripts/gcs-emulator.py --port 14499 "${@%%=*}" >/dev/null 2>&1 &
  pids+=($!)
  export STORAGE_EMULATOR_HOST=http://127.0.0.1:14499 NO_PROXY=127.0.0.1,localhost
  sleep 1
fi
next=6501
for server in "$@"; do
  name="${server%%=*}" files=()
  [[ "${PSCALE_ROWS:-files}" != files ]] || files=(--store "gs://$name" --data-memory 128)
  PSCALE_PASSWORD=secret "${server#*=}" --data "$tmp/$name" --listen "127.0.0.1:$next" \
    --cache-memory 1024 "${files[@]}" >"$tmp/$name.log" 2>&1 &
  pid[$name]=$! port[$name]=$next
  pids+=($!)
  names+=("$name")
  next=$((next + 1))
done
sleep 4

q() {
  PGPASSWORD=secret psql -h 127.0.0.1 -p "${port[$1]}" -U postgres -X -q -At -v ON_ERROR_STOP=1 "${@:2}"
}
# Memory may be full until files are written.
retry() {
  local n
  for n in $(seq 60); do
    ! q "$@" 2>"$tmp/refused" || return 0
    sleep 1
  done
  cat "$tmp/refused" >&2
  return 1
}
if [[ "${PSCALE_SHAPES:-few}" == @(few|subqueries) ]]; then
  for n in "${names[@]}"; do
    q "$n" -c "create table big (id int primary key, c int, ten int, pad text)" -c "create table small (k int, ten int)"
    for i in $(seq 0 9); do
      retry "$n" -c "insert into big select g, (g::bigint * 7919 % 1000000)::int,
        (g::bigint * 7919 % 1000000)::int / 10, repeat('x', 80)
        from generate_series($((i * 100000)), $((i * 100000 + 99999))) g"
    done
    retry "$n" -c "create index on big (c)"
    retry "$n" -c "create index on big (ten)"
    retry "$n" -c "insert into small select k, k / 10 from (select (g::bigint * 611953 % 1000000)::int as k
      from generate_series(1, 1000) g) s"
  done
fi
# Columns whose values have one row in 2, in 10 and so on, all over the table, and one whose
# rows lie together.
if [[ "${PSCALE_SHAPES:-few}" == @(shares|covered) ]]; then
  for n in "${names[@]}"; do
    columns="" values=""
    for s in 2 10 30 100 1000 10000; do
      columns+=", s$s int" values+=", (g::bigint * 7919 % $s)::int"
    done
    q "$n" -c "create table fact (id int primary key$columns, near int, v int, pad text)"
    for i in $(seq 0 4); do
      retry "$n" -c "insert into fact select g$values, g / 5000, g, 'some text of a row number ' || g
        from generate_series($((i * 100000)), $((i * 100000 + 99999))) g"
    done
    for c in s2 s10 s30 s100 s1000 s10000 near; do
      retry "$n" -c "create index on fact ($c)"
    done
    q "$n" -c "create table ten (id int primary key, a int)" \
      -c "insert into ten select g, g from generate_series(0, 9) g"
  done
fi
if [[ "${PSCALE_SHAPES:-few}" == tenants ]]; then
  for n in "${names[@]}"; do
    q "$n" -c "create table cust (w int, id int, name text, primary key (w, id))" \
      -c "create table ord (w int, id int, c int, d int, primary key (w, id))" \
      -c "create table line (w int, o int, n int, v int, pad text, primary key (w, o, n))"
    q "$n" -c "insert into cust select w, g, 'name ' || g from generate_series(1, 20) w, generate_series(1, 500) g"
    q "$n" -c "insert into ord select w, g, (g * 7919) % 500 + 1, g % 365
      from generate_series(1, 20) w, generate_series(1, 10000) g"
    for i in $(seq 0 9); do
      retry "$n" -c "insert into line select w, g, n, g + n, repeat('x', 40)
        from generate_series($((i * 2 + 1)), $((i * 2 + 2))) w, generate_series(1, 10000) g, generate_series(1, 3) n"
    done
    retry "$n" -c "create index on ord (w, c)"
  done
fi
# Kinds that very unlike shares of the rows have, on both sides of a table that joins them.
if [[ "${PSCALE_SHAPES:-few}" == learned ]]; then
  for n in "${names[@]}"; do
    q "$n" -c "create table da (id int primary key, kind text not null)" \
      -c "create table db (id int primary key, kind text not null)" \
      -c "create table f (id int primary key, a int not null, b int not null, v int not null, pad text not null)"
    q "$n" -c "insert into da select g, case when g = 77 then 'single' when g % 100 = 0 then 'rare' else 'common' end
      from generate_series(1, 5000) g" \
      -c "insert into db select g, case when g % 1000 = 0 then 'rare' else 'common' end from generate_series(1, 20000) g"
    for i in $(seq 0 4); do
      retry "$n" -c "insert into f select g, 1 + (g::bigint * 7919 % 5000)::int, 1 + (g::bigint * 104729 % 20000)::int,
        g % 1000, repeat('x', 60) from generate_series($((i * 100000)), $((i * 100000 + 99999))) g"
    done
    retry "$n" -c "create index on f (a)"
    retry "$n" -c "create index on f (b)"
  done
fi
q postgres -c "vacuum analyze"
sleep 12

# A name, how often it runs, and the query: X is a random key, L a hundred of them.
queries=(
  "join_pk 300 select sum(length(pad)) from small s join big b on b.id = s.k"
  "join_index 300 select sum(length(pad)) from small s join big b on b.c = s.k"
  "join_ten 100 select sum(length(pad)) from small s join big b on b.ten = s.ten"
  "index_range 300 select sum(length(pad)) from big where c between X and X + 1999"
  "index_limit 3000 select id, pad from big where c >= X order by c limit 100"
  "index_one 3000 select id, pad from big where c >= X order by c limit 1"
  "in_100 3000 select sum(length(pad)) from big where id in (L)"
)
if [[ "${PSCALE_SHAPES:-few}" == subqueries ]]; then
  queries=(
    "by_key 100 select sum(length((select pad from big b where b.id = s.k))) from small s"
    "by_key_one 9000 select (select c from big b where b.id = s.id + 1) from big s where s.id = X"
    "by_keys 5 select count((select c from big b where b.id = s.c)) from big s where s.id < 50000"
    "top_rows 100 select sum(l.id) from small s, lateral (select id from big b where b.c > s.k order by b.c limit 3) l"
    "group_each 100 select count(l.n) from small s left join lateral (select sum(b.id) as n from big b where b.c between s.k and s.k + 20) l on true"
    "array_each 100 select count(array(select b.id from big b where b.ten = s.ten)) from small s"
    "exists_or 100 select count(*) from small s where s.k < 9 or exists (select 1 from big b where b.c = s.k and b.id > s.ten)"
    "in_case 100 select count(case when k % 2 = 0 then (select c from big b where b.id = s.k) end) from small s"
    "union_each 100 select sum((select sum(id) from (select id from big b where b.id = s.k union all select id from big b where b.c = s.k) u)) from small s"
  )
fi
if [[ "${PSCALE_SHAPES:-few}" == shares ]]; then
  queries=("all 20 select sum(v) from fact")
  for s in 2 10 30 100 1000 10000; do
    queries+=("one_in_$s $((s < 100 ? 20 : 2 * s)) select sum(v) from fact where s$s = 1"
      "join_$s $((s < 1000 ? 20 : s / 5)) select sum(v) from ten join fact on s$s = a")
  done
  queries+=("near_1 200 select sum(v) from fact where near = 7"
    "near_5 40 select sum(v) from fact where near between 7 and 11"
    "near_50 20 select sum(v) from fact where near between 7 and 56"
    "near_back 100 select v from fact where near between 7 and 8 order by near desc"
    "far_back 40 select v from fact where s1000 between 1 and 2 order by s1000 desc"
    "near_join 40 select sum(v) from ten join fact on near = a and a < 2")
fi
if [[ "${PSCALE_SHAPES:-few}" == covered ]]; then
  queries=()
  for s in 2 10 30 1000 10000; do
    n=$((s < 1000 ? 5 * s : 2 * s))
    queries+=("count_$s $n select count(*) from fact where s$s = 1"
      "ids_$s $n select id from fact where s$s = 1")
  done
  queries+=("ids_back 100 select id from fact where s1000 between 1 and 20 order by s1000 desc"
    "ids_sum 100 select s30, sum(id) from fact where s30 < 3 and id % 2 = 0 group by s30"
    "in_index 300 select count(*), max(id) from fact where s1000 in (1, 5, 9, 77, 500)"
    "count_join 300 select count(*) from ten join fact on s1000 = a"
    "exists_join 3000 select count(*) from ten where exists (select 1 from fact where s10000 = a)"
    "one_id 9000 select id from fact where s10000 = 5 limit 1")
fi
# W is a random tenant.
if [[ "${PSCALE_SHAPES:-few}" == tenants ]]; then
  of="from ord o join line l on l.o = o.id"
  queries=(
    "both 5000 select sum(l.v) $of and l.w = o.w where o.w = W and l.w = W and o.c = 9"
    "one_told 5000 select sum(l.v) $of and l.w = o.w where o.w = W and o.c = 9"
    "not_joined 5000 select sum(l.v) $of where o.w = W and l.w = W and o.c = 9"
    "one_row 9000 select l.* $of and l.w = o.w where o.w = W and l.w = W and o.id = 77"
    "three 5000 select c.name, sum(l.v) $of and l.w = o.w join cust c on c.w = o.w and c.id = o.c
      where o.w = W and c.w = W and l.w = W and o.c = 9 group by 1"
    "outer 5000 select o.id, l.v from ord o left join line l on l.w = o.w and l.o = o.id and l.n = 1
      where o.w = W and o.c = 9"
    "semi 5000 select count(*) from ord o where o.w = W and o.c = 9 and exists
      (select 1 from line l where l.w = W and l.o = o.id and l.v > 5)"
    "all 50 select count(*), sum(l.v) $of and l.w = o.w where o.w = W and l.w = W"
    "half 100 select count(*), sum(l.v) $of and l.w = o.w where o.w = W and l.w = W and o.d < 100"
  )
fi
if [[ "${PSCALE_SHAPES:-few}" == learned ]]; then
  of="select count(*), sum(f.v) from f join da on f.a = da.id join db on f.b = db.id where"
  queries=(
    "one_a 300 $of da.kind = 'single' and db.kind = 'common'"
    "rare_a 100 $of da.kind = 'rare' and db.kind = 'common'"
    "rare_b 200 $of da.kind = 'common' and db.kind = 'rare'"
    "both 200 $of da.kind = 'rare' and db.kind = 'rare'"
    "turns 50 $of da.kind = 'single' and db.kind = 'common'; $of da.kind = 'common' and db.kind = 'rare';
      $of da.kind = 'rare' and db.kind = 'common'; $of da.kind = 'rare' and db.kind = 'rare'"
    "one_row 9000 select f.v, da.kind from f join da on f.a = da.id where f.id = X / 2"
    "few_rows 5000 select sum(f.v) from f join da on f.a = da.id join db on f.b = db.id where f.id between X / 2 and X / 2 + 9"
  )
  for query in "${queries[@]}"; do
    queries+=("${query/ /_off }")
  done
fi
for query in "${queries[@]}"; do
  read -r name count sql <<<"${query//$'\n'/ }"
  # Postgres takes any setting whose name has a dot.
  set_first=""
  [[ "$name" != *_off ]] || set_first="set pscale.plan_feedback = off;"
  awk -v n="$count" -v sql="$sql" -v first="$set_first" 'BEGIN {
    srand(5); print "\\o /dev/null"; print first
    for (i = 0; i < n; i++) {
      s = sql; gsub(/X/, int(rand() * 990000), s); gsub(/W/, int(rand() * 20) + 1, s)
      if (s ~ /\(L\)/) {
        l = int(rand() * 1000000)
        for (k = 1; k < 100; k++) l = l "," int(rand() * 1000000)
        sub(/\(L\)/, "(" l ")", s)
      }
      print s ";"
    }
  }' >"$tmp/$name.sql"
done

# Nanoseconds of CPU: of the process, its ended threads too, or of the last backend, which tells its
# own before it ends.
spent() { awk '{ print ($14 + $15) * 10000000 }' "/proc/$1/stat"; }
cat >"$tmp/backend.sql" <<EOF
\\o
\\set cpu \`cut -d' ' -f1 /proc/\$(pgrep -n -P ${pid[postgres]} -f 127.0.0.1)/schedstat\`
\\echo :cpu
EOF
for _ in $(seq "$rounds"); do
  for query in "${queries[@]}"; do
    read -r name count _ <<<"$query"
    for n in "${names[@]}"; do
      from="$(date +%s%N)"
      if [[ "$n" == postgres ]]; then
        cpu="$(q "$n" -f "$tmp/$name.sql" -f "$tmp/backend.sql" | tail -1)"
      else
        before="$(spent "${pid[$n]}")"
        q "$n" -f "$tmp/$name.sql"
        cpu=$(($(spent "${pid[$n]}") - before))
      fi
      echo "$name $n $((cpu / count / 1000)) $((($(date +%s%N) - from) / count / 1000))"
    done
  done
done | sort | awk '
  { k = $1 " " $2; if (!(k in cpu)) { cpu[k] = $3; wall[k] = $4 } }
  $3 < cpu[k] { cpu[k] = $3 }
  $4 < wall[k] { wall[k] = $4 }
  END { for (k in cpu) { split(k, n, " "); printf "%-12s %-10s cpu_us %6d wall_us %6d\n", n[1], n[2], cpu[k], wall[k] } }
' | sort
