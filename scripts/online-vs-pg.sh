#!/usr/bin/env bash
# CREATE INDEX with and without CONCURRENTLY on a million rows of 100 bytes, here and in Postgres 17 on this
# machine: wall time on an idle server, one kind after another in turns, and what a writer waits for beside a
# build (M11 online AC-661, AC-666).
#
#   PSCALE_ROUNDS=5 scripts/online-vs-pg.sh [name=binary ..]
#
# With no binary it builds this tree's as shipped. By hand, not a gate: numbers of a shared machine
# are provisional.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
if (($# == 0)); then
  cargo build -q --profile dist -p pscale-node
  set -- pscale=./target/dist/pscale
fi
bin="$(scripts/pg17.sh 2>/dev/null)"

tmp="$(mktemp -d /var/tmp/pscale-online.XXXXXX)"
chmod 755 "$tmp"
pids=()
stop() {
  kill "${pids[@]}" 2>/dev/null || true
  sleep 1
  rm -rf "$tmp"
}
trap stop EXIT

declare -A port
names=(postgres)
as=(env)
mkdir "$tmp/postgres"
if [[ "$(id -u)" == 0 ]]; then
  as=(setpriv --reuid=nobody --regid="$(id -g nobody)" --clear-groups)
  chown nobody "$tmp/postgres"
fi
"${as[@]}" "$bin/initdb" -D "$tmp/postgres" -U postgres -A trust --locale=C.UTF-8 -E UTF8 >/dev/null
"${as[@]}" "$bin/postgres" -D "$tmp/postgres" -p 6500 -k '' -c shared_buffers=1GB -c jit=off \
  >"$tmp/postgres.log" 2>&1 &
port[postgres]=6500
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
  [[ "${PSCALE_ROWS:-files}" != files ]] || files=(--store "gs://$name")
  PSCALE_PASSWORD=secret "${server#*=}" --data "$tmp/$name" --listen "127.0.0.1:$next" \
    --cache-memory 1024 "${files[@]}" >"$tmp/$name.log" 2>&1 &
  port[$name]=$next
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

for s in "${names[@]}"; do
  q "$s" -c "create table big (id int primary key, c int, s text)"
  for i in $(seq 0 9); do
    retry "$s" -c "insert into big select g, (g::bigint * 7919 % 1000000)::int, repeat('x', 72) || (g % 5000)
      from generate_series($((i * 100000)), $((i * 100000 + 99999))) g"
  done
done
q postgres -c "vacuum analyze big"
# Postgres uses two more processes to sort. `postgres_alone` is the same without them.
names+=(postgres_alone)
port[postgres_alone]=${port[postgres]}
for _ in $(seq "${PSCALE_ROUNDS:-5}"); do
  for column in c s; do
    for how in "" " concurrently"; do
      for s in "${names[@]}"; do
        # What the last one left to be written is.
        sleep 1
        [[ "$s" == postgres_alone ]] && alone=0 || alone=2
        export PGOPTIONS="-c max_parallel_maintenance_workers=$alone"
        [[ "$s" == postgres* ]] || unset PGOPTIONS
        begin="$(date +%s%N)"
        retry "$s" -c "create index$how i on big ($column)"
        echo "$s $column create_index${how/ /_} $((($(date +%s%N) - begin) / 1000000))"
        q "$s" -c "drop index i"
      done
    done
  done
done >"$tmp/all"
# What one update after another, with a twentieth of a second between them, waits for beside a build, and without one.
{
  echo '\timing on'
  for i in $(seq 160); do
    echo "update big set c = c where id = $((i * 3331));"
    echo '\! sleep 0.05'
  done
} >"$tmp/writer.sql"
for s in "${names[@]:0:$(($# + 1))}"; do
  for how in idle concurrently; do
    retry "$s" -f "$tmp/writer.sql" >"$tmp/writer" 2>&1 &
    writer=$!
    sleep 0.5
    while kill -0 "$writer" 2>/dev/null; do
      [[ "$how" != idle ]] || { sleep 1 && continue; }
      retry "$s" -c "create index concurrently i on big (c)"
      q "$s" -c "drop index concurrently if exists i" 2>/dev/null || q "$s" -c "drop index i"
    done
    wait "$writer" 2>/dev/null || true
    awk '/^Time:/ { print $2 }' "$tmp/writer" | sort -n | awk -v s="$s" -v how="$how" '
      { v[NR] = $1 } END { print "writer", s, how, "n=" NR, "median_ms=" v[int((NR + 1) / 2)], "longest_ms=" v[NR] }'
  done
done
sort -k1,3 -k4,4n "$tmp/all" | awk '
  function print_last() { print last, v[int((n + 1) / 2)], v[1] }
  { k = $1 " " $2 " " $3; if (k != last) { if (n) print_last(); n = 0; last = k } v[++n] = $4 }
  END { print_last() }' | sed '1i server column kind median_ms least_ms'
