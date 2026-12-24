#!/usr/bin/env bash
# COPY against Postgres 17.12 on this machine (M3 tools AC-445): the same files read into and
# written from the same tables through psql, in text, CSV and binary. Prints the server's CPU time
# for one row, the best of three runs that take turns, and the ratio; exits 1 if pscale takes more
# anywhere.
#
#   scripts/copy-vs-pg.sh                       every table, format and direction
#   scripts/copy-vs-pg.sh accounts text in      one of them
#
# Both keep their data in a new temporary directory on the same file system and sync the commit.
# What a server does in the second after the statement counts too. Not a gate: numbers on a shared
# cloud host are provisional.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
scripts/pg17-build.sh >/dev/null
bin="${PG17:-/opt/pg17}/bin"
[[ -n "${PSCALE_BIN:-}" ]] || cargo build -q --profile dist -p pscale-node
pscale_bin="${PSCALE_BIN:-target/dist/pscale}"
rows="${PSCALE_ROWS:-200000}"

tmp="$(mktemp -d /var/tmp/pscale-copy.XXXXXX)"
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
"${as[@]}" "$bin/postgres" -D "$tmp/pg" -p 6442 -k '' -c shared_buffers=512MB \
  -c max_wal_size=8GB >"$tmp/pg.log" 2>&1 &
pgpid=$!
PSCALE_PASSWORD=secret "$pscale_bin" --data "$tmp/ps" --listen 127.0.0.1:6443 >"$tmp/ps.log" 2>&1 &
pscale=$!
for _ in $(seq 100); do
  grep -q 'ready to accept' "$tmp/pg.log" && grep -q listening "$tmp/ps.log" && break
  sleep 0.1
done

# <server> <statement> [file]: runs it, its input or output that file.
run() {
  local port=6443
  [[ "$1" != postgres ]] || port=6442
  PGPASSWORD=secret "$bin/psql" -X -q -v ON_ERROR_STOP=1 -h 127.0.0.1 -p "$port" -U postgres \
    -d postgres -c "$2"
}

# The CPU time of a server and of all its processes, those that ended too, in ticks.
ticks() {
  local pids="$pscale"
  [[ "$1" != postgres ]] || pids="$pgpid $(pgrep -P "$pgpid" | tr '\n' ' ')"
  local p sum=0 one
  for p in $pids; do
    one="$(sed 's/.*) //' "/proc/$p/stat" 2>/dev/null |
      awk -v all="$p" -v main="$pgpid" '{ print $12 + $13 + (all == main ? $14 + $15 : 0) }')"
    sum=$((sum + ${one:-0}))
  done
  echo "$sum"
}

declare -A columns query
# pgbench's.
columns[accounts]="aid int primary key, bid int, abalance int, filler char(84)"
query[accounts]="select i, i % 100, 0, '' from generate_series(1, $rows) i"
columns[numbers]="id bigint primary key, a int, b float8, c numeric(12,2), d date, e timestamp, f bool"
query[numbers]="select i, i % 1000, i / 7.0, (i % 100000) / 100.0, date '2020-01-01' + i % 1000,
  timestamp '2020-01-01' + i * interval '1 minute', i % 3 = 0 from generate_series(1, $rows) i"
columns[words]="id int primary key, name text, note varchar(200)"
query[words]="select i, 'user ' || i || ', the \"first\"', repeat(md5(i::text) || ' ', 4)
  from generate_series(1, $rows) i"

slow=0
printf '%-9s %-6s %-3s %9s %9s %6s\n' table format way pg_ns ps_ns ratio
for table in accounts numbers words; do
  [[ -z "${1:-}" || "$1" == "$table" ]] || continue
  run postgres "create table source_$table (${columns[$table]})"
  run postgres "insert into source_$table ${query[$table]}"
  run postgres "vacuum analyze source_$table"
  for format in text csv binary; do
    [[ -z "${2:-}" || "$2" == "$format" ]] || continue
    run postgres "copy source_$table to stdout (format $format)" >"$tmp/data"
    for way in in out; do
      declare -A best=([postgres]=999999999 [pscale]=999999999)
      for turn in 1 2 3; do
        for s in postgres pscale; do
          t="${table}_${format}_$turn"
          if [[ "$way" == in ]]; then
            run "$s" "create table $t (${columns[$table]})"
            from="$(ticks "$s")"
            run "$s" "copy $t from stdin (format $format)" <"$tmp/data"
            sleep 1
          else
            from="$(ticks "$s")"
            run "$s" "copy $t to stdout (format $format)" >"$tmp/out"
            cmp "$tmp/data" "$tmp/out"
          fi
          took=$(($(ticks "$s") - from))
          ((took >= best[$s])) || best[$s]="$took"
        done
      done
      [[ -z "${3:-}" || "$3" == "$way" ]] || continue
      awk -v t="$table" -v f="$format" -v w="$way" -v n="$rows" -v hz="$(getconf CLK_TCK)" \
        -v pg="${best[postgres]}" -v ps="${best[pscale]}" 'BEGIN {
          printf "%-9s %-6s %-3s %9.0f %9.0f %6.2f\n", t, f, w, pg / hz / n * 1e9, ps / hz / n * 1e9, ps / pg
          exit ps > pg }' || slow=1
    done
  done
done
exit "$slow"
