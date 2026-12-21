#!/usr/bin/env bash
# Instructions per operation, Postgres 17 against pscale-wire, by callgrind
# (docs/milestones/M3/wire/SPEC.md, AC-19 and AC-20). Counts are stable on a
# shared host where wall time is not. Linux x86-64, needs valgrind; pgbench of
# version 14 or newer for AC-20.
#
#   scripts/wire-baseline.sh
#
# Postgres's side runs the server under callgrind with collection toggled on
# only inside the functions the spec names, so every count is that share:
#   AC-19: printtup, with secure_write off, for SELECT a, b, c, d FROM t over
#          the benchmark table (pscale_wire::testkit::TABLE_SQL), text and binary.
#   AC-20: exec_bind_message without PortalStart, exec_describe_portal_message,
#          exec_execute_message without PortalRun but with the row's printtup,
#          ReadCommand and ReadyForQuery without secure_read and secure_write,
#          per pgbench -M prepared SELECT 1 transaction.
# pscale-wire's side runs the bench body under callgrind (PSCALE_WIRE_LOOP).
# Each side is measured at two loop counts; the difference over the extra
# iterations is the cost of one, with setup cancelled out.
set -euo pipefail
shopt -s inherit_errexit
cd "$(dirname "$0")/.."
. scripts/lib/py.sh

command -v valgrind >/dev/null || { echo "wire-baseline: valgrind not on PATH" >&2; exit 2; }
if [ "$(id -u)" = 0 ]; then
  # Postgres refuses to run as root and runs as nobody, who cannot read root's cache.
  export PSCALE_PG17_DIR=${PSCALE_PG17_DIR:-/var/tmp/pscale/pg-17.9.0}
fi
bin=$(scripts/pg17.sh)
work=$(mktemp -d)
as=()
if [ "$(id -u)" = 0 ]; then
  chown nobody "$work"
  as=(runuser -u nobody --)
fi
port=54118
pg_stop() { "${as[@]}" "$bin/pg_ctl" -D "$work/d" -m fast -w stop >/dev/null 2>&1 || true; }
trap 'pg_stop; rm -rf "$work"' EXIT

"${as[@]}" "$bin/initdb" -D "$work/d" -U postgres --auth=trust -E UTF8 --locale=C --no-instructions >/dev/null
opts="-p $port -k $work -c listen_addresses= -c autovacuum=off -c jit=off -c shared_buffers=128MB"
"${as[@]}" "$bin/pg_ctl" -D "$work/d" -o "$opts" -l "$work/log" -w start >/dev/null
table_sql=$(sed -n '/TABLE_SQL: &str = "/,/";/p' crates/wire/src/testkit/table.rs \
  | sed -e 's/.*TABLE_SQL: &str = "//' -e 's/";$//' -e 's/\\$//' | tr -s ' \n' ' ')
psql_run() { py - "$work" "$port" <<PY
import socket, struct, sys
s = socket.socket(socket.AF_UNIX); s.connect("%s/.s.PGSQL.%s" % (sys.argv[1], sys.argv[2]))
b = struct.pack("!I", 196608) + b"user\0postgres\0database\0postgres\0\0"
s.sendall(struct.pack("!I", len(b) + 4) + b)
q = """$1""".encode() + b"\0"
s.sendall(b"Q" + struct.pack("!I", len(q) + 4) + q)
data = b""
while not data.endswith(b"Z\0\0\0\x05I"):
    chunk = s.recv(65536)
    if not chunk or b"SERROR" in data + chunk:
        raise SystemExit("wire-baseline: %r" % (data + chunk))
    data += chunk
PY
}
psql_run "$table_sql"
psql_run "VACUUM ANALYZE t"
pg_stop

# Runs Postgres under callgrind with the given toggles, runs "$@" against it,
# and prints the instructions collected in the backend that served it.
under_callgrind() {
  local toggles=$1; shift
  rm -rf "$work/cg"; mkdir -p "$work/cg"; chmod 777 "$work/cg"
  local args=(--tool=callgrind --trace-children=yes --collect-atstart=no "--callgrind-out-file=$work/cg/cg.%p")
  for t in $toggles; do args+=("--toggle-collect=$t"); done
  "${as[@]}" valgrind "${args[@]}" "$bin/postgres" -D "$work/d" $opts >"$work/vg.log" 2>&1 &
  for _ in $(seq 600); do [ -S "$work/.s.PGSQL.$port" ] && break; sleep 0.2; done
  sleep 2
  "$@" >/dev/null
  pg_stop; wait || true
  local best=0
  for f in "$work"/cg/cg.*; do
    n=$(awk '/^summary:/ {print $2}' "$f")
    [ "${n:-0}" -gt "$best" ] && best=$n
  done
  echo "$best"
}

per_op() { # name small large toggles command, its count written @N@
  local name=$1 small=$2 large=$3 toggles=$4; shift 4
  local a b
  a=$(under_callgrind "$toggles" "${@/@N@/$small}")
  b=$(under_callgrind "$toggles" "${@/@N@/$large}")
  echo $(( (b - a) / (large - small) ))
}

rows_toggles="printtup secure_write"
pg_text=$(per_op text 2 12 "$rows_toggles" py scripts/lib/wire_client.py "$work" "$port" 0 @N@)
pg_binary=$(per_op binary 2 12 "$rows_toggles" py scripts/lib/wire_client.py "$work" "$port" 1 @N@)

trip_toggles="exec_bind_message PortalStart exec_describe_portal_message exec_execute_message PortalRun printtup ReadCommand ReadyForQuery secure_read secure_write"
echo 'SELECT 1;' > "$work/select1.sql"
chmod 644 "$work/select1.sql"
pg_trip=""
if command -v pgbench >/dev/null; then
  pg_trip=$(per_op trip 200 1200 "$trip_toggles" pgbench -h "$work" -p "$port" -U postgres -n -M prepared -c 1 -t @N@ -f "$work/select1.sql" postgres)
fi

cargo build -q --release -p pscale-wire --features testkit --benches
wire_bench=$(ls -t target/release/deps/wire-* | grep -v '\.d$' | head -1)
wire_op() { # name small large
  local a b
  a=$(PSCALE_WIRE_LOOP="$1:$2" valgrind --tool=callgrind --callgrind-out-file=/dev/null "$wire_bench" 2>&1 | awk '/Collected :/ {print $4}')
  b=$(PSCALE_WIRE_LOOP="$1:$3" valgrind --tool=callgrind --callgrind-out-file=/dev/null "$wire_bench" 2>&1 | awk '/Collected :/ {print $4}')
  echo $(( (b - a) / ($3 - $2) ))
}
w_text=$(wire_op rows/encode_text_2048 2 12)
w_binary=$(wire_op rows/encode_binary_2048 2 12)
w_trip=$(wire_op session/extended_roundtrip 200 1200)

rows=2048
printf '%-34s %14s %14s %8s\n' "instructions per" "Postgres 17" "pscale-wire" "ratio"
ratio() { py -c "print('%.2f' % ($2 / $1))"; }
printf '%-34s %14d %14d %8s\n' "row, text (AC-19)" $((pg_text / rows)) $((w_text / rows)) "$(ratio "$pg_text" "$w_text")"
printf '%-34s %14d %14d %8s\n' "row, binary (AC-19)" $((pg_binary / rows)) $((w_binary / rows)) "$(ratio "$pg_binary" "$w_binary")"
if [ -n "$pg_trip" ]; then
  printf '%-34s %14d %14d %8s\n' "prepared SELECT 1 (AC-20)" "$pg_trip" "$w_trip" "$(ratio "$pg_trip" "$w_trip")"
else
  echo "pgbench not on PATH: AC-20's Postgres side not run; pscale-wire $w_trip per round trip"
fi
