#!/usr/bin/env bash
# portable: no
# Compares what a group's leader does for its part of a two-group commit with Postgres 17's
# two-phase commit of the same update, in instructions per transaction under callgrind (AC-16 of
# docs/milestones/M4/two-phase/SPEC.md).
#
# Workload: read-committed transactions that overwrite one of 10,000 keys with a 100-byte value.
#   pscale   crates/txn/benches/spread.rs: a row in each of two groups, from the begin to the
#            last acknowledgement between the groups: the write, the prepare and the outcome in
#            each group's log (sealed, through Raft, to a null disk), the messages. One-voter
#            groups. All of it is counted and halved: a group's share.
#   Postgres `postgres --single`: BEGIN; UPDATE; PREPARE TRANSACTION; COMMIT PREPARED, on a
#            fillfactor-50 table, fsync=off, full_page_writes=off. Counted: ExecutorRun +
#            PrepareTransaction + FinishPreparedTransaction. Left out, which favours Postgres:
#            parsing, planning, executor start-up, beginning and ending the transaction that
#            COMMIT PREPARED itself runs in, and whatever a coordinator would do.
# pscale is counted as the difference of two runs, so that start-up cancels out.
#
#   scripts/twophase-vs-pg.sh        exits 1 if pscale needs more instructions
#
# Needs valgrind and Postgres 17 at $PG17 (default /opt/pg17, scripts/pg17-build.sh). As
# root it runs Postgres as the unprivileged user `pgo`.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
PG17=${PG17:-/opt/pg17}
N=${PSCALE_TWOPHASE_PG_TXNS:-10000}
command -v valgrind >/dev/null || { echo "twophase-vs-pg.sh: needs valgrind" >&2; exit 2; }
"$PG17/bin/postgres" --version | grep -q ' 17\.' ||
  { echo "twophase-vs-pg.sh: $PG17 is not Postgres 17" >&2; exit 2; }
tmp="$(mktemp -d /tmp/twophase-vs-pg.XXXXXX)"
trap 'rm -rf "$tmp"' EXIT
chmod 755 "$tmp"
run=(bash -c)
if [ "$(id -u)" = 0 ]; then
  id pgo >/dev/null 2>&1 || useradd -m pgo
  chown pgo "$tmp"
  run=(su pgo -c)
fi

# Inclusive instructions of each function whose name contains a pattern, summed.
incl() { # file pattern...
  local f=$1; shift
  callgrind_annotate --inclusive=yes --threshold=100 "$f" 2>/dev/null | python3 -c '
import re, sys
pats = sys.argv[1:]
tot = {p: 0 for p in pats}
for line in sys.stdin:
    m = re.match(r"\s*([\d,]+) \([^)]*\)\s+\S*?:(.*) \[", line)
    if not m:
        continue
    n, name = int(m.group(1).replace(",", "")), m.group(2)
    for p in pats:
        if re.search(p, name):
            tot[p] += n
print(" ".join(str(tot[p]) for p in pats))' "$@"
}

# --- Postgres ---------------------------------------------------------------------------
value="$(python3 -c 'print("\\x" + "07" * 100)')"
"${run[@]}" "$PG17/bin/initdb -D $tmp/data -U postgres --no-locale -E UTF8 >/dev/null"
opts="-c fsync=off -c full_page_writes=off -c autovacuum=off -c checkpoint_timeout=1h -c max_wal_size=10GB"
opts+=" -c max_prepared_transactions=10"
{
  echo "CREATE TABLE t (k int8 PRIMARY KEY, v bytea) WITH (fillfactor = 50);"
  echo "INSERT INTO t SELECT i, '$value'::bytea FROM generate_series(0, 9999) i;"
  echo "VACUUM t;"
  echo "CHECKPOINT;"
} >"$tmp/setup.sql"
python3 - "$N" "$value" >"$tmp/run.sql" <<'PY'
import sys
n, v = int(sys.argv[1]), sys.argv[2]
for i in range(n):
    print("BEGIN;")
    print(f"UPDATE t SET v = '{v}'::bytea WHERE k = {i % 10000};")
    print("PREPARE TRANSACTION 'g';")
    print("COMMIT PREPARED 'g';")
PY
"${run[@]}" "$PG17/bin/postgres --single -D $tmp/data $opts postgres <$tmp/setup.sql >/dev/null"
"${run[@]}" "valgrind --tool=callgrind --callgrind-out-file=$tmp/pg.cg \
  $PG17/bin/postgres --single -D $tmp/data $opts postgres <$tmp/run.sql >/dev/null 2>$tmp/pg.err" ||
  { cat "$tmp/pg.err" >&2; exit 2; }
if grep -q ERROR "$tmp/pg.err"; then grep -m3 ERROR "$tmp/pg.err" >&2; exit 2; fi
read -r pg_exec pg_prep pg_fin < <(incl "$tmp/pg.cg" '^ExecutorRun$' '^PrepareTransaction$' '^FinishPreparedTransaction$')

# --- pscale -----------------------------------------------------------------------------
bin="$(cargo bench -q -p pscale-txn --bench spread --no-run --message-format=json 2>/dev/null |
  python3 -c 'import json,sys
for l in sys.stdin:
    m = json.loads(l)
    if m.get("reason") == "compiler-artifact" and m["target"]["name"] == "spread" and m.get("executable"):
        print(m["executable"])')"
for w in 50 100; do
  PSCALE_SPREAD_LOOP=$w valgrind --tool=callgrind --callgrind-out-file="$tmp/ps$w.cg" "$bin" --bench \
    >/dev/null 2>"$tmp/ps$w.err" || { cat "$tmp/ps$w.err" >&2; exit 2; } &
done
wait
read -r a < <(incl "$tmp/ps50.cg" '^<spread::Pair>::window$')
read -r b < <(incl "$tmp/ps100.cg" '^<spread::Pair>::window$')
for c in "$pg_exec" "$pg_prep" "$pg_fin" "$a" "$b"; do
  # A pattern that matched nothing (a symbol inlined away) would skew the ratio silently.
  [ "$c" -gt 0 ] || { echo "twophase-vs-pg: a profiled function was not found" >&2; exit 2; }
done
pg=$(( (pg_exec + pg_prep + pg_fin) / N ))
ps=$(( (b - a) / (50 * 100 * 2) ))
printf 'postgres 17: %d (update %d, prepare %d, commit prepared %d)\n' \
  "$pg" $(( pg_exec / N )) $(( pg_prep / N )) $(( pg_fin / N ))
printf 'pscale:      %d a group\n' "$ps"
printf 'ratio (postgres / pscale): %sx\n' "$(awk "BEGIN{printf \"%.2f\", $pg / $ps}")"
[ "$ps" -le "$pg" ]
