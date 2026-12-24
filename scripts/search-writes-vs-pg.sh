#!/usr/bin/env bash
# What keeping a full-text index up to date costs, against Postgres 17 (docs/milestones/M10/commits/SPEC.md, AC-61 and AC-62): the CPU of committing
# 200,000 rows of 50 words, 100 to a transaction, with an index over them and without.
#
#   scripts/search-writes-vs-pg.sh
#
# Postgres: the backend's CPU while a procedure copies the rows from another table, with a GIN index on
# to_tsvector('simple', body), and gin_clean_pending_list at the end, since pscale's segments are written as well.
# pscale: the process's, from crates/search/benches/live: commits through its log, folds, and the work that indexes them.
# Both without fsync. By hand at a milestone, not the gate: the times of a shared machine are provisional.
set -euo pipefail

cd "$(dirname "$0")/.."
pg="$(dirname "$(scripts/pg17.sh)")"
port="${PSCALE_PG_PORT:-55421}"
rows="${PSCALE_LIVE_ROWS:-200000}"
data="$(mktemp -d)"
as() { if [ "$(id -u)" = 0 ]; then su nobody -s /bin/sh -c "$*"; else sh -c "$*"; fi; }
PSCALE_LIVE_ROWS=$rows PSCALE_LIVE_TSV=$data/rows.tsv cargo bench -q -p pscale-search --bench live 2>/dev/null
[ "$(id -u)" = 0 ] && chown -R nobody "$data" && chmod -R a+rX "$pg"
as "'$pg/bin/initdb' -D '$data/pg' -E UTF8 --locale=C -U postgres >/dev/null"
opts="-p $port -k /tmp -c fsync=off -c shared_buffers=1GB -c jit=off -c autovacuum=off -c max_wal_size=8GB"
as "'$pg/bin/pg_ctl' -D '$data/pg' -o '$opts' -l '$data/log' -w start >/dev/null"
trap 'as "'"'$pg/bin/pg_ctl'"' -D '"'$data/pg'"' -m fast stop >/dev/null" || true; rm -rf "$data"' EXIT

psql -h /tmp -p "$port" -U postgres -X -q -At -v ON_ERROR_STOP=1 <<S
\\set QUIET on
CREATE TABLE raw (id int8 PRIMARY KEY, body text);
\\copy raw FROM '$data/rows.tsv'
VACUUM ANALYZE raw;
CREATE TABLE plain (id int8 PRIMARY KEY, body text);
CREATE TABLE docs (id int8 PRIMARY KEY, body text);
CREATE INDEX words ON docs USING gin (to_tsvector('simple', body));
CREATE PROCEDURE fill(name text) LANGUAGE plpgsql AS \$\$
BEGIN
  FOR i IN 0 .. $rows / 100 - 1 LOOP
    EXECUTE format('INSERT INTO %I SELECT id, body FROM raw WHERE id >= \$1 AND id < \$1 + 100', name) USING i * 100;
    COMMIT;
  END LOOP;
END \$\$;
CREATE FUNCTION cpu() RETURNS float8 VOLATILE LANGUAGE sql AS \$\$
  SELECT (f[12]::float8 + f[13]::float8) * 10000 FROM (
    SELECT string_to_array(regexp_replace(pg_read_file('/proc/' || pg_backend_pid() || '/stat'), '^.*\) ', ''), ' ')) s(f)
\$\$;
SELECT cpu() AS at \\gset
CALL fill('plain');
SELECT 'postgres  commits without an index ' || lpad(round(((cpu() - :at) / $rows)::numeric, 1)::text, 8) || ' us a row';
SELECT cpu() AS at \\gset
CALL fill('docs');
SELECT 'postgres  commits with an index    ' || lpad(round(((cpu() - :at) / $rows)::numeric, 1)::text, 8) || ' us a row';
SELECT count(gin_clean_pending_list('words')) AS n \\gset
SELECT 'postgres  and its list merged      ' || lpad(round(((cpu() - :at) / $rows)::numeric, 1)::text, 8) || ' us a row';
S
