#!/usr/bin/env bash
# portable: no
# A database that is whole on one machine, with whole replicas on two others, against Postgres 17
# with two synchronous standbys, all on this machine (AC-80 of docs/milestones/M4/whole/SPEC.md): transactions per
# second and the CPU time of all the servers' processes for one, the best of some rounds that take
# turns (crates/node/benches/load.rs). A commit is on the disks of two of three machines in both.
#
#   alone       pscale as the only node, nothing replicated
#   <name>      three nodes of pscale that each have all of one group; the client is at its leader
#   pg-alone    Postgres without standbys
#   postgres    Postgres that waits for one of two standbys, `ANY 1 (a, b)`
#
#   scripts/replicated-vs-pg.sh [name=binary ..]       this tree's, as shipped, if none is given
#   PSCALE_LOADS="select_pk" PSCALE_CLIENTS="1 4 8" PSCALE_ROUNDS=5 PSCALE_TLS=require  as they say
#
# PSCALE_TENANTS=6 has as many small databases instead, in twelve groups with a voter on each of the three
# nodes (AC-82), and in the one Postgres with its standbys. Each client is in the next database:
#
#   <name>        the client is at the node that leads its database
#   <name>-any    it is at any of the three nodes in turn, which passes it on if it does not lead
#
# PSCALE_TLS=require has Postgres replicate over TLS, as nodes always do; without it, as by default,
# Postgres has less to do. `alone` is the first binary. Not a gate: numbers on a shared cloud host are provisional, and
# all three machines share its cores. Nothing is folded into files: a node's
# default memory for data holds six databases for some rounds, and two binaries take some 5 GB of disk.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
if (($# == 0)); then
  cargo build -q --profile dist -p pscale-node
  set -- pscale=./target/dist/pscale
fi
bin="$(scripts/pg17.sh 2>/dev/null)"
built="$(cargo bench -q -p pscale-node --bench load --bench transfer --no-run \
  --message-format json | sed -n 's/.*"executable":"\([^"]*\)".*/\1/p')"
load="$(grep '/load-' <<<"$built" | tail -1)"
nodes="$(grep '/transfer-' <<<"$built" | tail -1)"
[[ -x "$load" && -x "$nodes" ]] || { echo "replicated-vs-pg.sh: no load client was built" >&2; exit 2; }

tmp="$(mktemp -d /var/tmp/replicated-vs-pg.XXXXXX)"
chmod 755 "$tmp"
pids=() alone=""
stop() {
  exec 9>&- || true
  # What a script starts in the background ignores the interrupt, unless it asks for it as Postgres does.
  for p in "${pids[@]}"; do kill -INT "$p" 2>/dev/null || true; done
  [[ -z "$alone" ]] || kill "$alone" 2>/dev/null || true
  sleep 2
  # One whose standbys are gone waits for them.
  for p in "${pids[@]}"; do kill -QUIT "$p" 2>/dev/null || true; done
  sleep 0.5
  rm -rf "$tmp"
}
trap stop EXIT

as=(env)
[[ "$(id -u)" != 0 ]] || as=(setpriv --reuid=nobody --regid="$(id -g nobody)" --clear-groups env "HOME=$tmp")
own() { [[ "$(id -u)" != 0 ]] || chown -R nobody "$@"; }
# <directory> <port> <options...>
postgres() {
  "${as[@]}" "$bin/postgres" -D "$tmp/$1" -p "$2" -k '' -c shared_buffers=512MB "${@:3}" >"$tmp/$1.log" 2>&1 &
  pids+=("$!")
  local n
  for n in $(seq 100); do
    ! grep -q 'ready to accept' "$tmp/$1.log" || return 0
    sleep 0.1
  done
  cat "$tmp/$1.log" >&2
  return 1
}
for d in main plain; do
  mkdir "$tmp/$d"
  own "$tmp/$d"
  "${as[@]}" "$bin/initdb" -D "$tmp/$d" -U postgres -A trust --locale=C.UTF-8 -E UTF8 >/dev/null
done
openssl req -new -x509 -days 2 -nodes -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 \
  -subj /CN=localhost -out "$tmp/main/server.crt" -keyout "$tmp/main/server.key" 2>/dev/null
chmod 600 "$tmp/main/server.key"
own "$tmp/main"
postgres plain 6450
plain="${pids[-1]}"
# The pinned binaries have no pg_basebackup: each standby begins as a copy of the new cluster.
for s in a b; do
  cp -a "$tmp/main" "$tmp/$s"
  touch "$tmp/$s/standby.signal"
  echo "primary_conninfo = 'host=127.0.0.1 port=6451 user=postgres application_name=$s sslmode=${PSCALE_TLS:-disable}'" \
    >>"$tmp/$s/postgresql.auto.conf"
  own "$tmp/$s"
done
postgres main 6451 -c ssl=on
pg="${pids[-1]}"
postgres a 6452
pg+=",${pids[-1]}"
postgres b 6453
pg+=",${pids[-1]}"
psql -q -h 127.0.0.1 -p 6451 -U postgres \
  -c "alter system set synchronous_standby_names = 'ANY 1 (a, b)'" -c "select pg_reload_conf()" >/dev/null

PSCALE_PASSWORD=secret "${1#*=}" --data "$tmp/alone" --listen 127.0.0.1:6454 >"$tmp/alone.log" 2>&1 &
alone=$!
tenants=""
for ((i = 0; i < ${PSCALE_TENANTS:-0}; i++)); do
  tenants+="${tenants:+,}tenant$i"
  psql -q -h 127.0.0.1 -p 6451 -U postgres -c "create database tenant$i" >/dev/null
done
arms=("pg-alone 127.0.0.1:6450 $plain postgres" "postgres 127.0.0.1:6451 $pg postgres" "alone 127.0.0.1:6454 $alone postgres")
[[ -z "$tenants" ]] || arms=("postgres 127.0.0.1:6451 $pg $tenants")
mkfifo "$tmp/hold"
for server in "$@"; do
  name="${server%%=*}"
  how=(hold-whole "${server#*=}" "$tmp/$name")
  [[ -z "$tenants" ]] || how=(hold-many "${server#*=}" "$tmp/$name" "$PSCALE_TENANTS")
  "$nodes" "${how[@]}" <"$tmp/hold" >"$tmp/$name.at" &
done
exec 9>"$tmp/hold"
for server in "$@"; do
  name="${server%%=*}"
  for _ in $(seq 600); do
    (($(wc -l <"$tmp/$name.at") == 3 + ${PSCALE_TENANTS:-0})) && break
    sleep 0.1
  done
  if [[ -n "$tenants" ]]; then
    of="$(awk '$1 == "node" {print $3}' "$tmp/$name.at" | paste -sd,)"
    leading="$(awk '$1 != "node" {print $2}' "$tmp/$name.at" | paste -sd,)"
    # A fourth address, the first again, so that the turns of three nodes and of the databases differ.
    all="$(awk '$1 == "node" {print $2}' "$tmp/$name.at" | paste -sd,)"
    arms+=("$name $leading $of $tenants" "$name-any $all,${all%%,*} $of $tenants")
    continue
  fi
  { read -r at one && read -r _ two && read -r _ three; } <"$tmp/$name.at"
  arms+=("$name $at $one,$two,$three bank")
done
for arm in "${arms[@]}"; do
  read -r name at of database <<<"$arm"
  # The same databases as the arm before.
  [[ "$name" != *-any ]] || continue
  PSCALE_LOAD_DATABASE="$database" "$load" "$at" "$of" setup-small
done
sleep 2

read -r -a loads <<<"${PSCALE_LOADS:-select_pk update_pk insert_one tpcb_like}"
read -r -a clients <<<"${PSCALE_CLIENTS:-1 4 8}"
for _ in $(seq "${PSCALE_ROUNDS:-3}"); do
  for w in "${loads[@]}"; do
    for c in "${clients[@]}"; do
      n=4000
      [[ $w != select_* ]] || n=$((c == 1 ? 20000 : 60000))
      for arm in "${arms[@]}"; do
        read -r name at of database <<<"$arm"
        PSCALE_LOAD_DATABASE="$database" "$load" "$at" "$of" "$w" "$n" "$c" | sed "s/^/$name /" ||
          { cat "$tmp/out" "$tmp"/*/node*.log >&2; exit 1; }
      done
    done
  done
done >"$tmp/out"
python3 - "$tmp/out" <<'P'
import sys

best = {}
for line in open(sys.argv[1]):
    what, work, n, tps, us = line.split()
    old = best.get((work, int(n), what), (0.0, 1e9))
    best[work, int(n), what] = (max(old[0], float(tps)), min(old[1], float(us)))
print(f"{'workload':12} {'clients':>7} {'what':9} {'tps':>8} {'of postgres':>11} {'cpu us':>8} {'of postgres':>11}")
for (work, n, what), (tps, us) in best.items():
    rate, cpu = best[work, n, "postgres"]
    print(f"{work:12} {n:7} {what:9} {tps:8.0f} {tps / rate:11.2f} {us:8.1f} {us / cpu:11.2f}")
P
