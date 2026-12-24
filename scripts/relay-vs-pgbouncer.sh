#!/usr/bin/env bash
# portable: no
# A client whose node only relays it to the leader of its database, against a client of Postgres
# 17 behind PgBouncer, on this machine (AC-41 of docs/milestones/M4/several-nodes/SPEC.md):
# transactions per second and the CPU time of all the servers' processes for one, the best of three
# rounds that take turns (crates/node/benches/load.rs).
#
#   postgres   the client is at Postgres itself
#   session    behind PgBouncer, which gives each client a server connection of its own
#   prepared   behind PgBouncer, which shares them by transaction and tracks prepared statements
#   encrypted  session, with TLS between PgBouncer and Postgres, as nodes have it between them
#   direct     the client is at the node that leads its database
#   relayed    the client is at the other node, which leads nothing of it
#
#   scripts/relay-vs-pgbouncer.sh [workloads...]    select_pk and update_pk if none is given
#
# Needs `pgbouncer` in the path (Ubuntu's package will do). Exits 1 if relayed takes more CPU than
# session. Not a gate: numbers on a shared cloud host are provisional.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
bouncer="$(command -v pgbouncer || true)"
[[ -n "$bouncer" ]] || { echo "relay-vs-pgbouncer.sh: needs pgbouncer" >&2; exit 2; }
bin="$(scripts/pg17.sh 2>/dev/null)"
[[ -n "${PSCALE_BINARY:-}" ]] || cargo build -q --profile dist -p pscale-node
built="$(cargo bench -q -p pscale-node --bench load --bench transfer --no-run \
  --message-format json | sed -n 's/.*"executable":"\([^"]*\)".*/\1/p')"
load="$(grep '/load-' <<<"$built" | tail -1)"
nodes="$(grep '/transfer-' <<<"$built" | tail -1)"
[[ -x "$load" && -x "$nodes" ]] ||
  { echo "relay-vs-pgbouncer.sh: no load client was built" >&2; exit 2; }

tmp="$(mktemp -d /var/tmp/relay-vs-pgbouncer.XXXXXX)"
chmod 755 "$tmp"
pids=()
stop() {
  exec 9>&- || true
  for p in "${pids[@]}"; do kill -INT "$p" 2>/dev/null || true; done
  sleep 1
  rm -rf "$tmp"
}
trap stop EXIT

# Neither Postgres nor PgBouncer runs as root.
as=(env)
mkdir "$tmp/pg"
if [[ "$(id -u)" == 0 ]]; then
  as=(setpriv --reuid=nobody --regid="$(id -g nobody)" --clear-groups)
  chown nobody "$tmp/pg"
fi
"${as[@]}" "$bin/initdb" -D "$tmp/pg" -U postgres -A trust --locale=C.UTF-8 -E UTF8 >/dev/null
openssl req -new -x509 -days 2 -nodes -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 \
  -subj /CN=localhost -out "$tmp/pg/server.crt" -keyout "$tmp/pg/server.key" 2>/dev/null
chmod 600 "$tmp/pg/server.key"
[[ "$(id -u)" != 0 ]] || chown nobody "$tmp/pg/server.crt" "$tmp/pg/server.key"
"${as[@]}" "$bin/postgres" -D "$tmp/pg" -p 6441 -k '' -c shared_buffers=512MB -c ssl=on \
  >"$tmp/pg.log" 2>&1 &
pids+=("$!")
port=6442
for what in session prepared encrypted; do
  mode=session tls=disable
  [[ $what != prepared ]] || mode=transaction
  [[ $what != encrypted ]] || tls=require
  cat >"$tmp/$what.ini" <<INI
[databases]
postgres = host=127.0.0.1 port=6441
[pgbouncer]
listen_addr = 127.0.0.1
listen_port = $port
unix_socket_dir =
auth_type = any
pool_mode = $mode
default_pool_size = 20
server_tls_sslmode = $tls
max_prepared_statements = $([[ $mode == session ]] && echo 0 || echo 100)
log_connections = 0
log_disconnections = 0
INI
  sed -i "s/^postgres = .*/& user=postgres/" "$tmp/$what.ini"
  "${as[@]}" "$bouncer" -q "$tmp/$what.ini" >"$tmp/$what.log" 2>&1 &
  pids+=("$!")
  port=$((port + 1))
done
mkfifo "$tmp/hold"
"$nodes" hold "${PSCALE_BINARY:-./target/dist/pscale}" "$tmp/ps" <"$tmp/hold" >"$tmp/nodes" &
exec 9>"$tmp/hold"
for _ in $(seq 300); do
  grep -q 'ready to accept' "$tmp/pg.log" && (($(wc -l <"$tmp/nodes") == 2)) && break
  sleep 0.1
done
{ read -r leader one && read -r other two; } <"$tmp/nodes"

"$load" 127.0.0.1:6441 "${pids[0]}" setup-small
PSCALE_LOAD_DATABASE=bank "$load" "$leader" "$one" setup-small

workloads=("$@")
((${#workloads[@]})) || workloads=(select_pk update_pk)
for _ in 1 2 3; do
  for w in "${workloads[@]}"; do
    n=${PSCALE_LOAD_COUNT:-20000}
    for c in 1 8; do
      "$load" 127.0.0.1:6441 "${pids[0]}" "$w" "$n" "$c" | sed 's/^/postgres /'
      "$load" 127.0.0.1:6442 "${pids[0]},${pids[1]}" "$w" "$n" "$c" | sed 's/^/session /'
      "$load" 127.0.0.1:6443 "${pids[0]},${pids[2]}" "$w" "$n" "$c" | sed 's/^/prepared /'
      "$load" 127.0.0.1:6444 "${pids[0]},${pids[3]}" "$w" "$n" "$c" | sed 's/^/encrypted /'
      for at in "direct $leader" "relayed $other"; do
        PSCALE_LOAD_DATABASE=bank "$load" "${at#* }" "$one,$two" "$w" "$n" "$c" |
          sed "s/^/${at% *} /"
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
print(f"{'workload':12} {'clients':>7} {'what':9} {'tps':>8} {'cpu us':>8} {'of session':>10} {'of encrypted':>12}")
slow = False
for (work, n, what), (tps, us) in best.items():
    plain, tls = (us / best[work, n, k][1] for k in ("session", "encrypted"))
    slow |= what == "relayed" and plain > 1
    print(f"{work:12} {n:7} {what:9} {tps:8.0f} {us:8.1f} {plain:10.2f} {tls:12.2f}")
sys.exit(slow)
P
