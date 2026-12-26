#!/usr/bin/env bash
# pg_dump of one schema with its rows, from this server and from Postgres 17: the same text, in
# every format, and over several connections that share a snapshot. By hand, with both servers running (AC-441):
#   PG17="-h /tmp/pg17 -p 5417 -U postgres" OURS="-h 127.0.0.1 -p 5499 -U postgres" \
#     PGPASSWORD=... scripts/dump-vs-pg.sh
# The database `dump_theirs` of Postgres is made anew; ours must be empty, and the script leaves it so.
set -euo pipefail
cd "$(dirname "$0")/.."
bin=${PG17BIN:-/opt/pg17/bin}
read -ra pg <<<"${PG17:--h /tmp/pg17 -p 5417 -U postgres}"
read -ra ours <<<"${OURS:--h 127.0.0.1 -p 5499 -U postgres}"
schema=scripts/dump-vs-pg.sql
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

run() { "$bin/psql" -X -q -v ON_ERROR_STOP=1 "$@" >"$work/said"; }
# Without the lines that each run or server makes its own.
plain() { sed -E '/^\\(un)?restrict /d; /^-- Dumped (from|by)/d'; }

run "${pg[@]}" -c 'drop database if exists dump_theirs' -c 'create database dump_theirs'
run "${pg[@]}" -d dump_theirs -f "$schema"
there=$("$bin/psql" -X -At "${ours[@]}" -c "select count(*) from pg_class where oid >= 16384")
[ "$there" = 0 ] || { echo "dump-vs-pg: the database of OURS is not empty" >&2; exit 2; }
empty() {
    "$bin/psql" -X -q "${ours[@]}" -c 'drop schema if exists former, public, "Other", empty, renamed cascade' \
        -c 'create schema public authorization pg_database_owner' 2>/dev/null || true
}
clean() {
    empty
    rm -rf "$work"
}
trap clean EXIT
run "${ours[@]}" -f "$schema"
bad=0
for how in "" --inserts "--schema-only --clean --if-exists" "--data-only --column-inserts" \
    "--table=child" "--serializable-deferrable"; do
    # shellcheck disable=SC2086 # several words
    "$bin/pg_dump" "${ours[@]}" $how | plain >"$work/ours"
    # shellcheck disable=SC2086
    "$bin/pg_dump" "${pg[@]}" $how dump_theirs | plain >"$work/theirs"
    if ! diff "$work/ours" "$work/theirs" >"$work/diff"; then
        echo "pg_dump $how differs:" && head -40 "$work/diff"
        bad=1
    fi
done
for format in custom tar directory "directory -j 4"; do
    rm -rf "$work/${format%% *}"
    # shellcheck disable=SC2086 # several words
    "$bin/pg_dump" "${ours[@]}" --format=$format -f "$work/${format%% *}"
    "$bin/pg_restore" -f - "$work/${format%% *}" | plain >"$work/ours"
    "$bin/pg_dump" "${pg[@]}" dump_theirs | plain | diff "$work/ours" - || bad=1
done
# What ours wrote makes the same database again, in Postgres and here. `public` stays, as every new
# database has it.
"$bin/pg_dump" "${ours[@]}" >"$work/dump"
plain <"$work/dump" >"$work/ours"
run "${pg[@]}" -c 'drop database if exists dump_restored' -c 'create database dump_restored'
run "${pg[@]}" -d dump_restored -f "$work/dump"
"$bin/pg_dump" "${pg[@]}" dump_restored | plain | diff "$work/ours" - || bad=1
"$bin/psql" -X -q "${ours[@]}" -c 'drop view first_by_name, "Other".a_view, grouped, of_whole' \
    -c 'drop table whole, part_of, part_of_3, child, parent, "Other".child cascade' -c 'drop schema "Other", empty, renamed cascade' \
    -c 'drop sequence own' 2>/dev/null
run "${ours[@]}" -f "$work/dump"
"$bin/pg_dump" "${ours[@]}" | plain | diff "$work/ours" - || bad=1
# The first schema, in which ours has its extensions, under another name and then gone.
for change in 'alter schema public rename to former' 'drop schema former cascade'; do
    run "${ours[@]}" -c "$change" 2>/dev/null
    run "${pg[@]}" -d dump_theirs -c "$change" 2>/dev/null
    "$bin/pg_dump" "${ours[@]}" | plain >"$work/ours"
    "$bin/pg_dump" "${pg[@]}" dump_theirs | plain | diff "$work/ours" - || bad=1
done
[ $bad = 0 ] && echo "dump-vs-pg: equal"
exit $bad
