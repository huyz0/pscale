#!/usr/bin/env bash
# The whole server against Postgres 17 on this machine (M3 server AC-107): the
# same workloads through the same client (crates/node/benches/load.rs), message
# for message pgbench's prepared mode, with one client and with eight. Prints
# each workload's transactions per second and the server's CPU time for one, the
# best of three runs that take turns, and the ratio of the CPU times; exits 1 if
# pscale takes more than Postgres anywhere.
#
#   scripts/server-vs-pg.sh                     every workload
#   scripts/server-vs-pg.sh select_pk 8         one workload, one number of clients
#   scripts/server-vs-pg.sh 'checked_*'         those whose names fit, here of a table with CHECKs
#   scripts/server-vs-pg.sh 'refer_*'           of one with a foreign key
#   scripts/server-vs-pg.sh 'serial_*'          of one whose key is a sequence's next number
#   scripts/server-vs-pg.sh 'lock_*'            of rows that are locked
#   scripts/server-vs-pg.sh 'merge_*'           MERGE, for which 'upsert_*' is the other way
#   scripts/server-vs-pg.sh 'divided_*'         of one with 64 partitions; its _new_pk makes a plan over 256
#   scripts/server-vs-pg.sh 'added_*'           of one whose rows are from before ADD COLUMN
#   PSCALE_CORES=separate scripts/server-vs-pg.sh select_pk 8
#   scripts/server-vs-pg.sh mixed               one query on several cores (OQ-70)
#   PSCALE_LONG=big_sort scripts/server-vs-pg.sh mixed    the same with a sort as the long query
#
# `mixed` runs a long query, with helpers and without, alone and among short statements: the
# client has the last core and the servers the others, runs take turns, and each line is the
# median of seven, or of 21 at full speed, where throughput varies most. It exits 1 if helpers
# take over 5% of the short statements' throughput (the median of the pairs' ratios), or leave them a higher 99th percentile than Postgres's workers do.
#
# The client runs on the server's cores unless PSCALE_CORES=separate gives each half of them,
# as when the application is on another machine. Transactions per second depend on it: on
# shared cores a Postgres backend settles beside its own client, and no wake-up leaves the
# core (OQ-57).
#
# Both keep their data in a new temporary directory on the same file system and
# sync every commit. Not a gate: numbers on a shared cloud host are provisional.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
bin="$(scripts/pg17.sh 2>/dev/null)"
# As shipped: optimised across crates, which takes some six minutes on four cores.
cargo build -q --profile dist -p pscale-node
load="$(cargo bench -q -p pscale-node --bench load --no-run --message-format json |
  sed -n 's/.*"executable":"\([^"]*load-[^"]*\)".*/\1/p' | tail -1)"
[[ -x "$load" ]] || { echo "server-vs-pg.sh: no load client was built" >&2; exit 2; }

server=() client=()
cores="$(nproc)"
[[ "${1:-}" != mixed ]] || PSCALE_CORES=mixed
case "${PSCALE_CORES:-shared}" in
mixed)
  ((cores >= 3)) || { echo "server-vs-pg.sh: mixed needs three cores" >&2; exit 2; }
  server=(taskset -c "0-$((cores - 2))")
  client=(taskset -c "$((cores - 1))")
  ;;
shared) ;;
separate)
  ((cores >= 2)) || { echo "server-vs-pg.sh: separate cores need two" >&2; exit 2; }
  server=(taskset -c "0-$((cores / 2 - 1))")
  client=(taskset -c "$((cores / 2))-$((cores - 1))")
  ;;
*)
  echo "server-vs-pg.sh: PSCALE_CORES is shared or separate" >&2
  exit 2
  ;;
esac

tmp="$(mktemp -d /var/tmp/pscale-vs-pg.XXXXXX)"
chmod 755 "$tmp"
pscale="" pgpid=""
stop() {
  [[ -z "$pscale" ]] || kill "$pscale" 2>/dev/null || true
  [[ -z "$pgpid" ]] || kill -INT "$pgpid" 2>/dev/null || true
  sleep 1
  rm -rf "$tmp"
}
trap stop EXIT

# Postgres refuses to run as root.
as=(env)
mkdir "$tmp/pg"
if [[ "$(id -u)" == 0 ]]; then
  as=(setpriv --reuid=nobody --regid="$(id -g nobody)" --clear-groups)
  chown nobody "$tmp/pg"
fi
"${as[@]}" "$bin/initdb" -D "$tmp/pg" -U postgres -A trust --locale=C.UTF-8 -E UTF8 >/dev/null
"${server[@]}" "${as[@]}" "$bin/postgres" -D "$tmp/pg" -p 6432 -k '' -c shared_buffers=512MB \
  -c max_parallel_workers_per_gather=0 >"$tmp/pg.log" 2>&1 &
pgpid=$!
PSCALE_PASSWORD=secret "${server[@]}" ./target/dist/pscale --data "$tmp/ps" --listen 127.0.0.1:6433 \
  >"$tmp/ps.log" 2>&1 &
pscale=$!
for _ in $(seq 100); do
  grep -q 'ready to accept' "$tmp/pg.log" && grep -q listening "$tmp/ps.log" && break
  sleep 0.1
done
"$load" 127.0.0.1:6432 "$pgpid" setup
"$load" 127.0.0.1:6433 "$pscale" setup

# <server> <workload> <clients> <each per second, 0 as fast as they can> <scans>: two lines,
# without helpers and with one for each further core.
mixed() {
  local address=127.0.0.1:6433 pid="$pscale" helpers
  [[ "$1" != postgres ]] || address=127.0.0.1:6432 pid="$pgpid"
  : >"$tmp/0"
  : >"$tmp/$((cores - 2))"
  local runs=7
  [[ "$4" != 0 || "$3" == 0 ]] || runs=21
  for _ in $(seq "$runs"); do
    for helpers in 0 $((cores - 2)); do
      "${client[@]}" "$load" "$address" "$pid" mixed "$2" "$3" "$4" "$5" "$helpers" 2 >>"$tmp/$helpers"
    done
  done
  for helpers in 0 $((cores - 2)); do
    printf '%-9s %-10s %7s %6s %5s %7s' "$1" "$2" "$3" "$4" "$5" "$helpers"
    for column in 2 3 4 5 6 7; do
      printf ' %8s' "$(cut -d' ' -f"$column" "$tmp/$helpers" | sort -g | sed -n "$((runs / 2 + 1))p")"
    done
    printf '\n'
  done | tee -a "$tmp/mixed"
  [[ "$1" != pscale || "$3" == 0 ]] || paste -d' ' "$tmp/0" "$tmp/$((cores - 2))" |
    awk '{ print $9 / $2 }' | sort -g | sed -n "$((runs / 2 + 1))p" >>"$tmp/ratios"
}
if [[ "${1:-}" == mixed ]]; then
  printf '%-9s %-10s %7s %6s %5s %7s %8s %8s %8s %8s %8s %8s\n' \
    server short clients each/s scans helpers tps p50_us p99_us p999_us scans/s cores
  for s in pscale postgres; do
    mixed "$s" select_pk 0 1 1
    mixed "$s" select_pk 8 0 1
    mixed "$s" select_pk 4 1000 1
    mixed "$s" select_pk 4 250 1
    mixed "$s" tpcb_like 4 100 1
  done
  echo "throughput of short statements with helpers, of that without: $(paste -sd' ' "$tmp/ratios")"
  awk 'NF == 1 { slow += $1 < 0.95; next }
    $3 == 0 { next }
    $1 == "pscale" && $6 > 0 { p99[$2 $3 $4] = $9 }
    $1 == "postgres" && $6 > 0 { slow += p99[$2 $3 $4] > $9 }
    END { exit slow > 0 }' "$tmp/ratios" "$tmp/mixed"
  exit
fi

# Workload and transactions, enough for a second or so of either server's CPU time.
sizes=("select_pk 40000" "select_range 10000" "tpcb_like 4000" "insert_one 16000" "agg_scan 8"
  "insert_indexed 16000" "insert_100 1500" "update_pk 10000" "update_100 1000" "delete_pk 10000"
  "delete_100 1000" "copy_10k 10" "checked_insert_1 16000" "checked_insert_100 1500" "checked_update_1 10000"
  "checked_update_100 1000" "update_from_1000 150" "update_from_again 1000" "upsert_1 10000"
  "upsert_100 1000" "upsert_new_100 1500" "upsert_nothing_100 1500"
  "merge_1 10000" "merge_100 1000" "merge_new_100 1500" "merge_1000 150"
  "refer_insert_1 16000" "refer_insert_100 1500" "refer_insert_same 1500"
  "refer_update_1 10000" "serial_insert_1 16000" "serial_insert_100 1500" "serial_insert_1000 200" "nextval 40000"
  "lock_1 20000" "lock_100 3000" "lock_next 20000"
  "divided_pk 40000" "divided_insert_1 16000" "divided_insert_100 1500" "divided_update_1 10000"
  "divided_new_pk 5000" "whole_new_pk 5000"
  "added_pk 40000" "added_scan 40" "added_scan_old 40")
slow=0
printf '%-14s %7s %10s %10s %10s %10s %6s\n' \
  workload clients pg_tps ps_tps pg_us ps_us ratio
for s in "${sizes[@]}"; do
  read -r name count <<<"$s"
  [[ -z "${1:-}" || "$name" == $1 ]] || continue
  for clients in ${2:-1 8}; do
    : >"$tmp/pg.out"
    : >"$tmp/ps.out"
    for _ in 1 2 3; do
      "${client[@]}" "$load" 127.0.0.1:6432 "$pgpid" "$name" "$count" "$clients" >>"$tmp/pg.out"
      "${client[@]}" "$load" 127.0.0.1:6433 "$pscale" "$name" "$count" "$clients" >>"$tmp/ps.out"
    done
    best() { sort -g -k"$2" "$1" | { [[ $2 == 3 ]] && tail -1 || head -1; } | cut -d' ' -f"$2"; }
    pg_us="$(best "$tmp/pg.out" 4)" ps_us="$(best "$tmp/ps.out" 4)"
    ratio="$(awk "BEGIN{printf \"%.2f\", $ps_us / $pg_us}")"
    printf '%-14s %7s %10s %10s %10s %10s %6s\n' "$name" "$clients" \
      "$(best "$tmp/pg.out" 3)" "$(best "$tmp/ps.out" 3)" "$pg_us" "$ps_us" "$ratio"
    if awk "BEGIN{exit !($ratio > 1)}"; then slow=1; fi
  done
done
exit "$slow"
