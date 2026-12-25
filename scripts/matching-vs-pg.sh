#!/usr/bin/env bash
# The rows with some words by an index through the whole server, against Postgres 17 with its GIN on
# this machine (M10 AC-109): crates/node/benches/matching.rs loads the same rows into both, by the same
# client, and prints of each the server's CPU time for queries that find few rows and many. The ten
# best rows by bm25 stand beside those by ts_rank, and beside pg_textsearch's if that Postgres has it
# (PSCALE_PG17_DIR names one).
#
#   scripts/matching-vs-pg.sh          200,000 rows
#   scripts/matching-vs-pg.sh 20000    others
#
# Not a gate: the numbers of a shared cloud host are provisional.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
bin="$(scripts/pg17.sh 2>/dev/null)"
bench="$(cargo bench -q -p pscale-node --bench matching --no-run --message-format json |
  sed -n 's/.*"executable":"\([^"]*matching-[^"]*\)".*/\1/p' | tail -1)"
[[ -x "$bench" ]] || { echo "matching-vs-pg.sh: no client was built" >&2; exit 2; }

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
preload=()
[[ ! -e "$("$bin/pg_config" --pkglibdir)/pg_textsearch.so" ]] || preload=(-c shared_preload_libraries=pg_textsearch)
"${as[@]}" "$bin/postgres" "${preload[@]}" -D "$tmp/pg" -p 6432 -k '' -c shared_buffers=2GB -c fsync=off \
  >"$tmp/pg.log" 2>&1 &
pgpid=$!
for _ in $(seq 100); do
  grep -q 'ready to accept' "$tmp/pg.log" && break
  sleep 0.1
done

rows="${1:-200000}"
echo "== $rows rows: pscale"
"$bench" "$rows" pscale
echo "== $rows rows: Postgres"
"$bench" "$rows" 127.0.0.1:6432 "$pgpid"
