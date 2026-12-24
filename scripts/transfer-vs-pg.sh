#!/usr/bin/env bash
# portable: no
# A transfer between tables that two servers have, against Postgres 17 on this machine (AC-56 of
# docs/milestones/M4/spread-databases/SPEC.md): transfers per second and the CPU time of all the
# servers' processes for one, the best of three rounds that take turns
# (crates/node/benches/transfer.rs).
#
#   two-phase  two Postgres servers, PREPARE TRANSACTION and COMMIT PREPARED at each: the target
#   fdw        the same with postgres_fdw, whose commit is not atomic: for comparison only
#   pscale-1   two nodes, a group of one voter each: like for like, as no Postgres here has a replica
#   pscale-3   three nodes, groups of three voters: each commit is on two of them
#
# PSCALE_LEVEL=serializable has each transaction ask for that level; one that is refused is done again.
# The best rate and the lowest CPU time may be of different rounds. Each client has its own accounts,
# and each server its default isolation, so the rates say less than the CPU does. In pscale-3 one node may
# come to lead both groups; a transfer then stays on it and costs about half.
#
#   scripts/transfer-vs-pg.sh [clients...]      1 and 8 if none is given
#
# Exits 1 if pscale-1 takes more CPU than two-phase. All sync every commit. Not a gate: numbers on
# a shared cloud host are provisional.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
bin="$(scripts/pg17.sh 2>/dev/null)"
cargo build -q --profile dist -p pscale-node
load="$(cargo bench -q -p pscale-node --bench transfer --no-run --message-format json |
  sed -n 's/.*"executable":"\([^"]*transfer-[^"]*\)".*/\1/p' | tail -1)"
[[ -x "$load" ]] || { echo "transfer-vs-pg.sh: no load client was built" >&2; exit 2; }

tmp="$(mktemp -d /var/tmp/transfer-vs-pg.XXXXXX)"
chmod 755 "$tmp"
pids=()
stop() {
  for p in "${pids[@]}"; do kill -INT "$p" 2>/dev/null || true; done
  sleep 1
  rm -rf "$tmp"
}
trap stop EXIT

# Postgres refuses to run as root.
as=(env)
if [[ "$(id -u)" == 0 ]]; then
  as=(setpriv --reuid=nobody --regid="$(id -g nobody)" --clear-groups)
fi
for i in 1 2; do
  mkdir "$tmp/pg$i"
  if [[ "$(id -u)" == 0 ]]; then chown nobody "$tmp/pg$i"; fi
  "${as[@]}" "$bin/initdb" -D "$tmp/pg$i" -U postgres -A trust --locale=C.UTF-8 -E UTF8 >/dev/null
  "${as[@]}" "$bin/postgres" -D "$tmp/pg$i" -p "643$i" -k '' -c shared_buffers=512MB \
    -c max_prepared_transactions=64 >"$tmp/pg$i.log" 2>&1 &
  pids+=("$!")
done
for _ in $(seq 100); do
  grep -q 'ready to accept' "$tmp/pg1.log" && grep -q 'ready to accept' "$tmp/pg2.log" && break
  sleep 0.1
done

n=${PSCALE_TRANSFERS:-8000}
clients=("$@")
((${#clients[@]})) || clients=(1 8)
for round in 1 2 3; do
  for c in "${clients[@]}"; do
    for what in two-phase fdw; do
      "$load" "$n" "$c" "$what" 127.0.0.1:6431 "${pids[0]}" 127.0.0.1:6432 "${pids[1]}"
    done
    for voters in 1 3; do
      "$load" "$n" "$c" pscale ./target/dist/pscale "$tmp/ps$round-$c-$voters" "$voters"
      rm -rf "$tmp/ps$round-$c-$voters"
    done
  done
done >"$tmp/out"
python3 - "$tmp/out" <<'E'
import sys

best = {}
for line in open(sys.argv[1]):
    what, n, *numbers = line.split()
    tps, us, refused = map(float, numbers)
    old = best.get((int(n), what), (0.0, 1e9, 1e9))
    best[int(n), what] = (max(old[0], tps), min(old[1], us), min(old[2], refused))
print(f"{'clients':>7} {'what':10} {'tps':>8} {'cpu us':>8} {'of two-phase':>13} {'refused':>8}")
slow = False
for (n, what), (tps, us, refused) in sorted(best.items()):
    ratio = us / best[n, "two-phase"][1]
    slow |= what == "pscale-1" and ratio > 1
    print(f"{n:7} {what:10} {tps:8.0f} {us:8.1f} {ratio:13.2f} {refused:8.3f}")
sys.exit(slow)
E
