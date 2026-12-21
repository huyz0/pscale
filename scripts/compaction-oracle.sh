#!/usr/bin/env bash
# Compaction against Postgres 17 (docs/milestones/M2/compaction/SPEC.md, AC-104 and AC-115).
#
#   scripts/compaction-oracle.sh             re-record the transcripts into a temp dir, fail on
#                                            any difference from crates/fold/tests/oracle/, then
#                                            run the replay test (tests/oracle.rs)
#   scripts/compaction-oracle.sh --record    re-record crates/fold/tests/oracle/ in place
#   scripts/compaction-oracle.sh --baseline  time VACUUM FULL of compact/gc's rows, with and
#                                            without the key index, 3 runs each
#
# Postgres 17 comes from PSCALE_PG17_DIR (default /var/tmp/pscale/pg-17.9.0), fetched from
# Maven Central's zonky embedded-postgres jar when absent. As root it runs as nobody. System
# psql (any version from 12) is the client. By hand at a milestone, not the gate.
set -euo pipefail

cd "$(dirname "$0")/.."
mode="${1:-check}"
pg="${PSCALE_PG17_DIR:-/var/tmp/pscale/pg-17.9.0}"
port="${PSCALE_PG_PORT:-55417}"
jar="https://repo1.maven.org/maven2/io/zonky/test/postgres/embedded-postgres-binaries-linux-amd64/17.9.0/embedded-postgres-binaries-linux-amd64-17.9.0.jar"

if [ ! -x "$pg/bin/postgres" ]; then
  dl="$(mktemp -d)"
  curl -fsSL -o "$dl/pg.jar" "$jar"
  python3 -I -c "import sys, zipfile; zipfile.ZipFile(sys.argv[1]).extractall(sys.argv[2])" \
    "$dl/pg.jar" "$dl/x"
  mkdir -p "$pg"
  tar -xJf "$dl"/x/*.txz -C "$pg"
  rm -rf "$dl"
fi

data="$(mktemp -d)"
as() { if [ "$(id -u)" = 0 ]; then su nobody -s /bin/sh -c "$*"; else sh -c "$*"; fi; }
[ "$(id -u)" = 0 ] && chown nobody "$data" && chmod -R a+rX "$pg"
as "'$pg/bin/initdb' -D '$data' -E UTF8 --locale=C -U postgres >/dev/null"
# The baseline gives Postgres its cheapest rewrite: no fsync, no WAL for the new relation
# (wal_level=minimal) and no parallel workers, so the ratio is per core.
opts="-p $port -k /tmp -c fsync=off"
[ "$mode" = --baseline ] && opts="$opts -c wal_level=minimal -c max_wal_senders=0 -c max_parallel_maintenance_workers=0"
as "'$pg/bin/pg_ctl' -D '$data' -o '$opts' -l '$data/log' -w start >/dev/null"
trap 'as "'"'$pg/bin/pg_ctl'"' -D '"'$data'"' -m fast stop >/dev/null" || true; rm -rf "$data"' EXIT

case "$mode" in
  --record)
    python3 scripts/compaction-oracle.py /tmp "$port" crates/fold/tests/oracle 1 2 3
    ;;
  --baseline)
    q() { psql -h /tmp -p "$port" -U postgres -X -q -v ON_ERROR_STOP=1 "$@"; }
    for idx in no yes; do
      for run in 1 2 3; do
        pk=""
        [ "$idx" = yes ] && pk=", PRIMARY KEY (db, tbl, k)"
        q -c "DROP TABLE IF EXISTS c" \
          -c "CREATE TABLE c (db int, tbl int, k int, v bytea $pk) WITH (autovacuum_enabled = off)"
        # compact/gc's rows: 100,000 of 200 bytes in four databases, then eight rounds each
        # rewriting an eighth of them (one in 64 deleted instead).
        q -c "INSERT INTO c SELECT i % 4 + 1, 0, i / 4,
                decode(repeat(lpad(to_hex(i % 251), 2, '0'), 170), 'hex')
              FROM generate_series(0, 99999) i"
        for r in 1 2 3 4 5 6 7 8; do
          q -c "UPDATE c SET v = decode(repeat(lpad(to_hex((k * 4 + db - 1 + $r * 13) % 251), 2, '0'), 170), 'hex')
                WHERE (k * 4 + db - 1) % 8 = $r - 1 AND (k * 4 + db - 1) % 64 <> 0" \
            -c "DELETE FROM c WHERE (k * 4 + db - 1) % 8 = $r - 1 AND (k * 4 + db - 1) % 64 = 0"
        done
        q -c "CHECKPOINT"
        echo "index=$idx run=$run $(q -c '\timing on' -c 'VACUUM FULL c' | grep Time)"
      done
    done
    ;;
  check)
    out="$(mktemp -d)"
    python3 scripts/compaction-oracle.py /tmp "$port" "$out" 1 2 3
    diff -r crates/fold/tests/oracle "$out"
    rm -rf "$out"
    cargo test -p pscale-fold --test oracle
    ;;
  *)
    echo "usage: $0 [--record|--baseline]" >&2
    exit 2
    ;;
esac
echo "compaction-oracle: ok"
