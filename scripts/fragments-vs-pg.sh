#!/usr/bin/env bash
# portable: no
# Queries over tables that are divided over three nodes, against Postgres 17 on this machine (AC-131 of
# docs/milestones/M4/joins/SPEC.md): milliseconds of CPU for one query, the least of some rounds that
# take turns (crates/node/benches/fragments.rs).
#
#   third     what the busiest node takes if each has a third of the rows in plain tables and all three
#             run the query at once: what each node should take
#   most      what the busiest node takes for the divided tables
#   all       what the three take together
#   postgres  one server with all the rows, without parallel workers
#
#   scripts/fragments-vs-pg.sh [rows] [rounds]      3,000,000 rows and 3 rounds if none is given
#
# Exits 1 if a node takes more than 1.1 times `third`, or all three more than Postgres. All rows are in
# memory. Not a gate: numbers on a shared cloud host are provisional.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
bin="$(scripts/pg17.sh 2>/dev/null)"
cargo build -q --profile dist -p pscale-node
load="$(cargo bench -q -p pscale-node --bench fragments --no-run --message-format json |
  sed -n 's/.*"executable":"\([^"]*fragments-[^"]*\)".*/\1/p' | tail -1)"
[[ -x "$load" ]] || { echo "fragments-vs-pg.sh: no load client was built" >&2; exit 2; }

tmp="$(mktemp -d /var/tmp/fragments-vs-pg.XXXXXX)"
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
"${as[@]}" "$bin/postgres" -D "$tmp/pg" -p 6431 -k '' -c shared_buffers=1GB -c work_mem=256MB -c jit=off \
  -c fsync=off -c max_parallel_workers_per_gather=0 >"$tmp/pg.log" 2>&1 &
pid=$!
for _ in $(seq 100); do
  grep -q 'ready to accept' "$tmp/pg.log" && break
  sleep 0.1
done

"$load" "${1:-3000000}" "${2:-3}" ./target/dist/pscale "$tmp/ps" 127.0.0.1:6431 "$pid" >"$tmp/out"
python3 - "$tmp/out" <<'P'
import sys

rounds = {}
for line in open(sys.argv[1]):
    name, what, *ms = line.split()
    rounds.setdefault(name, {}).setdefault(what, []).append([float(x) for x in ms])
print(f"{'query':12} {'third':>8} {'most':>8} {'all':>8} {'postgres':>8} {'most/third':>10} {'all/pg':>7} "
      f"{'ms':>7} {'pg ms':>7}")
slow = False
for name, of in rounds.items():
    third = min(max(r[:-1]) for r in of["third"])
    most = min(max(r[:-1]) for r in of["spread"])
    every = min(sum(r[:-1]) for r in of["spread"])
    pg = min(r[0] for r in of["postgres"])
    took = [min(r[-1] for r in of[w]) for w in ("spread", "postgres")]
    slow |= most > 1.1 * third or every > pg
    print(f"{name:12} {third:8.1f} {most:8.1f} {every:8.1f} {pg:8.1f} {most / third:10.2f} {every / pg:7.2f} "
          f"{took[0]:7.1f} {took[1]:7.1f}")
sys.exit(slow)
P
