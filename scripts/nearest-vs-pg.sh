#!/usr/bin/env bash
# The ten nearest rows by a vector index through the whole server, against Postgres 17 with
# pgvector's HNSW on this machine (M10 AC-86 and AC-92): crates/node/benches/nearest.rs loads the same
# clustered rows into both, by the same client, and prints of each the recall and the server's CPU time.
#
#   scripts/nearest-vs-pg.sh                  200,000 rows of 128 dimensions, 50,000 of 960
#   scripts/nearest-vs-pg.sh 20000 128        others
#
# The Postgres of scripts/pg17.sh needs pgvector: build https://github.com/pgvector/pgvector with its
# pg_config. Not a gate: the numbers of a shared cloud host are provisional.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
bin="$(scripts/pg17.sh 2>/dev/null)"
near="$(cargo bench -q -p pscale-node --bench nearest --no-run --message-format json |
  sed -n 's/.*"executable":"\([^"]*nearest-[^"]*\)".*/\1/p' | tail -1)"
[[ -x "$near" ]] || { echo "nearest-vs-pg.sh: no client was built" >&2; exit 2; }

tmp="$(mktemp -d /var/tmp/pscale-vs-pg.XXXXXX)"
chmod 755 "$tmp"
pgpid=""
stop() {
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
"${as[@]}" "$bin/postgres" -D "$tmp/pg" -p 6432 -k '' -c shared_buffers=2GB -c fsync=off \
  >"$tmp/pg.log" 2>&1 &
pgpid=$!
for _ in $(seq 100); do
  grep -q 'ready to accept' "$tmp/pg.log" && break
  sleep 0.1
done

compare() {
  echo "== $1 rows of $2 dimensions: pscale"
  "$near" "$1" "$2" pscale
  echo "== $1 rows of $2 dimensions: Postgres"
  "$near" "$1" "$2" 127.0.0.1:6432 "$pgpid"
}
if (($# == 2)); then
  compare "$1" "$2"
else
  compare 200000 128
  compare 50000 960
fi
