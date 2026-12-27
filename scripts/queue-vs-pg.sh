#!/usr/bin/env bash
# A table used as a queue, through the server and through Postgres 17 on this machine: rows are taken
# from its front and added at its end, and what is timed is how long it takes to find the first one, more
# and more deleted rows behind (M11 merging AC-604).
#
#   scripts/queue-vs-pg.sh [name=binary ..]
#   PSCALE_ROWS=memory scripts/queue-vs-pg.sh    without an object store: no files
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

tmp="$(mktemp -d /var/tmp/pscale-queue.XXXXXX)"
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
  [[ "${PSCALE_ROWS:-files}" != files ]] || files=(--store "gs://$name" --data-memory 128)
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

first="select id from q order by id limit 1"
take="with t as (select id from q order by id limit 1 for update skip locked)
  delete from q where id = (select id from t) returning id"
repeat() { awk -v n="$1" -v s="${2//$'\n'/ };" 'BEGIN { print "\\o /dev/null"; for (i = 0; i < n; i++) print s }'; }
repeat 1000 "$first" >"$tmp/first.sql"
repeat 4000 "$take" >"$tmp/take.sql"

# <server> <what> <times> <file>: microseconds for each.
timed() {
  local from
  from="$(date +%s%N)"
  q "$1" -f "$4"
  echo "$1 $2 $((($(date +%s%N) - from) / $3 / 1000)) us"
}

for n in "${names[@]}"; do
  q "$n" -c "create table q (id bigint primary key, job text)"
  for i in $(seq 0 5); do
    q "$n" -c "insert into q select g, repeat('x', 100)
      from generate_series($((i * 100000 + 1)), $((i * 100000 + 100000))) g"
  done
  # What the load leaves to do is not what is measured.
  sleep 15
  timed "$n" first_fresh 1000 "$tmp/first.sql"
  for i in 1 2 3; do
    timed "$n" "take_$((i * 4000))" 4000 "$tmp/take.sql"
  done
  timed "$n" first_after_12000 1000 "$tmp/first.sql"
  # A lot at once: the first look walks over them.
  q "$n" -c "delete from q where id <= 500000"
  timed "$n" first_after_500000 1000 "$tmp/first.sql"
  timed "$n" first_once_more 1000 "$tmp/first.sql"
  timed "$n" take_504000 4000 "$tmp/take.sql"
done
