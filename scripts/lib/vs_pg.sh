# shellcheck shell=bash
# Sourced by scripts that compare pscale with Postgres 17.12 on this machine: starts a server of
# each, with its data in a new temporary directory, $tmp, on the same file system, and stops both
# at the end. Set PSCALE_BIN to compare a binary that is there already.
scripts/pg17-build.sh >/dev/null
bin="${PG17:-/opt/pg17}/bin"
[[ -n "${PSCALE_BIN:-}" ]] || cargo build -q --profile dist -p pscale-node
pscale_bin="${PSCALE_BIN:-target/dist/pscale}"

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
"${as[@]}" "$bin/postgres" -D "$tmp/pg" -p 6442 -k '' -c shared_buffers=512MB \
  -c max_wal_size=8GB >"$tmp/pg.log" 2>&1 &
pgpid=$!
PSCALE_PASSWORD=secret "$pscale_bin" --data "$tmp/ps" --listen 127.0.0.1:6443 >"$tmp/ps.log" 2>&1 &
pscale=$!
for _ in $(seq 100); do
  grep -q 'ready to accept' "$tmp/pg.log" && grep -q listening "$tmp/ps.log" && break
  sleep 0.1
done

# <postgres or pscale>: the port it listens at.
port() {
  [[ "$1" == postgres ]] && echo 6442 || echo 6443
}

# <server> <statement>: runs it.
run() {
  PGPASSWORD=secret "$bin/psql" -X -q -v ON_ERROR_STOP=1 -h 127.0.0.1 -p "$(port "$1")" -U postgres \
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
