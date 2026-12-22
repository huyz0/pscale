#!/usr/bin/env bash
# portable: no
# Compares the commit path's instructions per transaction with Postgres 17, under callgrind
# (instruction counts, not wall time: a shared cloud host is too noisy for time).
#
# Workload on both sides: single-row read-committed transactions, each overwriting one of
# 10,000 keys with a 100-byte value, made durable before the reply.
#   pscale   crates/txn/benches/replica.rs: Engine begin/write/commit, the record sealed with
#            the production cipher (ModuleAead), proposed through Raft, persisted to a null
#            disk, committed, applied to the memtable, acknowledged. A one-voter group: no
#            follower round trip is counted, on either side.
#   Postgres `postgres --single`, `UPDATE t SET v = $v WHERE k = $k` in autocommit on a
#            fillfactor-50 table (HOT updates), fsync=off, full_page_writes=off.
# Two scopes per transaction:
#   log      pscale: encoding the record, taking it into the window, sealing, Raft,
#            persisting and window bookkeeping (everything in the window but the engine's
#            own work). Postgres: XLogInsert + XLogFlush.
#   commit   pscale: the whole window. Postgres: ExecutorRun + CommitTransaction (the
#            update, its index lookup, its WAL, the commit record and flush); parsing,
#            planning and executor start-up are left out, which favours Postgres.
# pscale is counted as the difference of two runs (300 and 600 windows of 100), so
# start-up (aws-lc's one-time jitter entropy collection) cancels out.
#
#   scripts/txlog-vs-pg.sh           both sides; exits 1 if pscale is slower in either scope
#
# Needs valgrind and Postgres 17 at $PG17 (default /opt/pg17, scripts/pg17-build.sh). As
# root it runs Postgres as the unprivileged user `pgo`.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
PG17=${PG17:-/opt/pg17}
N=${PSCALE_TXLOG_PG_TXNS:-20000}
command -v valgrind >/dev/null || { echo "txlog-vs-pg.sh: needs valgrind" >&2; exit 2; }
"$PG17/bin/postgres" --version | grep -q ' 17\.' ||
  { echo "txlog-vs-pg.sh: $PG17 is not Postgres 17" >&2; exit 2; }
tmp="$(mktemp -d /tmp/txlog-vs-pg.XXXXXX)"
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
    print(f"UPDATE t SET v = '{v}'::bytea WHERE k = {i % 10000};")
PY
"${run[@]}" "$PG17/bin/postgres --single -D $tmp/data $opts postgres <$tmp/setup.sql >/dev/null"
"${run[@]}" "valgrind --tool=callgrind --callgrind-out-file=$tmp/pg.cg \
  $PG17/bin/postgres --single -D $tmp/data $opts postgres <$tmp/run.sql >/dev/null 2>$tmp/pg.err" ||
  { cat "$tmp/pg.err" >&2; exit 2; }
read -r pg_ins pg_flush pg_exec pg_commit < <(incl "$tmp/pg.cg" '^XLogInsert$' '^XLogFlush$' '^ExecutorRun$' '^CommitTransaction$')
pg_log=$(( (pg_ins + pg_flush) / N ))
pg_all=$(( (pg_exec + pg_commit) / N ))

# --- pscale -----------------------------------------------------------------------------
cargo bench -q -p pscale-txn --bench replica --no-run 2>/dev/null
bin="$(cargo bench -q -p pscale-txn --bench replica --no-run --message-format=json 2>/dev/null |
  python3 -c 'import json,sys
for l in sys.stdin:
    m = json.loads(l)
    if m.get("reason") == "compiler-artifact" and m["target"]["name"] == "replica" and m.get("executable"):
        print(m["executable"])')"
for w in 300 600; do
  PSCALE_TXN_LOOP=$w valgrind --tool=callgrind --callgrind-out-file="$tmp/ps$w.cg" "$bin" --bench \
    >/dev/null 2>"$tmp/ps.err" || { cat "$tmp/ps.err" >&2; exit 2; }
done
win='^<replica::One>::window$'
eng='^<pscale_txn::engine::Engine>::(begin|write|commit(::<.*>)?|on_durable)$'
# Engine::commit's inclusive count holds the record's hand-off to the log: added back.
sub='^<pscale_txn::replica::host::Submit<.*> as pscale_txn::CommitLog>::append$'
read -r a_win a_eng a_sub < <(incl "$tmp/ps300.cg" "$win" "$eng" "$sub")
read -r b_win b_eng b_sub < <(incl "$tmp/ps600.cg" "$win" "$eng" "$sub")
for c in "$pg_ins" "$pg_flush" "$pg_exec" "$pg_commit" "$a_win" "$a_eng" "$a_sub" "$b_win" "$b_eng" "$b_sub"; do
  # A pattern that matched nothing (a symbol inlined away) would skew the ratio silently.
  [ "$c" -gt 0 ] || { echo "txlog-vs-pg: a profiled function was not found" >&2; exit 2; }
done
txns=$(( 300 * 100 ))
ps_all=$(( (b_win - a_win) / txns ))
ps_log=$(( (b_win - b_eng + b_sub - a_win + a_eng - a_sub) / txns ))

printf 'scope    postgres 17   pscale   ratio (postgres / pscale)\n'
slow=0
for s in log commit; do
  if [ $s = log ]; then p=$pg_log; q=$ps_log; else p=$pg_all; q=$ps_all; fi
  printf '%-8s %11d %8d   %sx\n' "$s" "$p" "$q" "$(awk "BEGIN{printf \"%.2f\", $p / $q}")"
  [ "$q" -gt "$p" ] && slow=1
done
exit $slow
