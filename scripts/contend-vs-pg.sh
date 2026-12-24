#!/usr/bin/env bash
# portable: no
# Transactions at SERIALIZABLE that are in each other's way, over two groups that two nodes lead, beside
# one Postgres 17 server on this machine (AC-67 of docs/milestones/M4/serializable/SPEC.md):
# commits per second, refusals for each commit, and the time from the first BEGIN to the commit
# (crates/node/benches/contend.rs has the workloads). Three rounds that take turns, their medians.
#
#   scripts/contend-vs-pg.sh [seconds of each]      5 if none is given
#
# Not a gate: OQ-79 says at which rates to change the rule, and numbers on a shared cloud host are
# provisional.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
bin="$(scripts/pg17.sh 2>/dev/null)"
cargo build -q --profile dist -p pscale-node
load="$(cargo bench -q -p pscale-node --bench contend --no-run --message-format json |
  sed -n 's/.*"executable":"\([^"]*contend-[^"]*\)".*/\1/p' | tail -1)"
[[ -x "$load" ]] || { echo "contend-vs-pg.sh: no load client was built" >&2; exit 2; }

tmp="$(mktemp -d /var/tmp/contend-vs-pg.XXXXXX)"
chmod 755 "$tmp"
pid=""
stop() {
  [[ -z "$pid" ]] || kill -INT "$pid" 2>/dev/null || true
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
"${as[@]}" "$bin/postgres" -D "$tmp/pg" -p 6433 -k '' -c shared_buffers=512MB >"$tmp/pg.log" 2>&1 &
pid=$!
for _ in $(seq 100); do
  grep -q 'ready to accept' "$tmp/pg.log" && break
  sleep 0.1
done

seconds="${1:-5}"
for round in 1 2 3; do
  "$load" "$seconds" postgres 127.0.0.1:6433
  "$load" "$seconds" pscale ./target/dist/pscale "$tmp/ps$round"
  rm -rf "$tmp/ps$round"
done >"$tmp/out"
python3 - "$tmp/out" <<'E'
import statistics
import sys

rounds = {}
for line in open(sys.argv[1]):
    who, what, *numbers = line.split()
    rounds.setdefault((what, who), []).append([float(n) for n in numbers])
print(f"{'workload':8} {'server':9} {'commits/s':>9} {'refused':>8} {'p50 ms':>8} {'p99 ms':>8} {'max ms':>8}")
for (what, who), all_ in sorted(rounds.items()):
    tps, refused, p50, p99, most = (statistics.median(n) for n in zip(*all_))
    print(f"{what:8} {who:9} {tps:9.0f} {refused:8.3f} {p50:8.2f} {p99:8.2f} {most:8.2f}")
E
