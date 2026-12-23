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
#   PSCALE_CORES=separate scripts/server-vs-pg.sh select_pk 8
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
case "${PSCALE_CORES:-shared}" in
shared) ;;
separate)
  cores="$(nproc)"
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

# Workload and transactions, enough for a second or so of either server's CPU time.
sizes=("select_pk 40000" "select_range 10000" "tpcb_like 4000" "insert_one 16000" "agg_scan 8"
  "insert_indexed 16000" "insert_100 1500" "update_pk 10000" "update_100 1000" "delete_pk 10000"
  "delete_100 1000" "copy_10k 10")
slow=0
printf '%-14s %7s %10s %10s %10s %10s %6s\n' \
  workload clients pg_tps ps_tps pg_us ps_us ratio
for s in "${sizes[@]}"; do
  read -r name count <<<"$s"
  [[ -z "${1:-}" || "$1" == "$name" ]] || continue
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
