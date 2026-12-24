#!/usr/bin/env python3
"""Record the rows that a new Postgres database has in its system tables (OQ-90).

  scripts/pg-syscat.py        write crates/syscat/pg/*.tsv, one file a table, and the texts

They are what pscale's system tables hold beside the rows of the user's own objects, and what
their columns, types and keys are made from. The connection is that of `scripts/pg-oracle.py`
(PGORACLE), whose server must allow a database to be made: the rows are those of a fresh copy of
`template0`, dropped afterwards.

A file is what `COPY` writes of the table in the order of its primary key. Left out are tables
that a new database has no rows in, rows that say something of the server they come from (its
databases, its locales, statistics) and the trees of views' rules, for which `<>` stands.
views.tsv has the text of every system view, defaults.tsv those of functions' defaults, and
checks.tsv those of check constraints: `pg_get_expr` and its like read them there.

Cannot catch: a table that pscale should fill for itself and does not; the tests of
crates/gateway compare those with Postgres.
"""
import importlib.util
import os
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "crates" / "syscat" / "pg"
FRESH = "pscale_syscat"

# Rows that are the server's own, or of a user.
SKIP = {"pg_database", "pg_authid", "pg_auth_members", "pg_statistic", "pg_init_privs",
        "pg_shdescription"}
WHERE = {"pg_collation": "t.oid < 12000", "pg_class": "t.oid < 16384",
         "pg_type": "t.oid < 16384", "pg_namespace": "t.oid < 16384"}
# Columns whose value is not kept, and what stands for it.
INSTEAD = {
    # A stamp of the server's own, which some minor versions keep there.
    ("pg_attribute", "attoptions"): "null",
    ("pg_rewrite", "ev_action"): "'<>'", ("pg_class", "relfrozenxid"): "'0'",
           ("pg_class", "relminmxid"): "'0'", ("pg_class", "relfilenode"): "0",
           ("pg_class", "relpages"): "0", ("pg_class", "relallvisible"): "0",
           ("pg_class", "reltuples"): "-1"}


def oracle():
    spec = importlib.util.spec_from_file_location("pg_oracle", ROOT / "scripts" / "pg-oracle.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def escaped(value):
    """A value as `COPY` writes it."""
    if value is None:
        return "\\N"
    for char, code in (("\\", "\\\\"), ("\t", "\\t"), ("\n", "\\n"), ("\r", "\\r")):
        value = value.replace(char, code)
    return value


def write(name, version, columns, rows):
    text = f"# PostgreSQL {version}, by scripts/pg-syscat.py. Do not edit.\n"
    text += "\t".join(columns) + "\n"
    text += "".join("\t".join(map(escaped, r)) + "\n" for r in rows)
    (OUT / f"{name}.tsv").write_text(text)
    print(f"pg-syscat: {name}.tsv: {len(rows)} rows, {len(text)} bytes")


def main():
    if len(sys.argv) > 1:
        sys.exit(__doc__)
    pg = oracle()
    server = pg.Pq(pg.CONNINFO)
    server.must(f"drop database if exists {FRESH}")
    server.must(f"create database {FRESH} template template0")
    db = pg.Pq(f"{pg.CONNINFO} dbname={FRESH}")
    version = db.must("show server_version")[0][0]
    if not version.startswith("17"):
        sys.exit(f"pg-syscat: Postgres 17 is wanted, not {version}")
    db.must("set search_path to pg_catalog")
    OUT.mkdir(parents=True, exist_ok=True)
    for old in OUT.glob("*.tsv"):
        os.remove(old)
    tables = db.must("""
        select c.oid::regclass::text, c.relname,
               coalesce((select string_agg('t.' || quote_ident(a.attname)
                                           || case when a.attcollation <> 0
                                              then ' collate "C"' else '' end, ', ' order by k.n)
                         from pg_index i, unnest(i.indkey) with ordinality k(attnum, n),
                              pg_attribute a
                         where i.indrelid = c.oid and i.indisprimary
                           and a.attrelid = c.oid and a.attnum = k.attnum), 't::text'),
               (select string_agg(a.attname || case when a.atttypid::regtype::text like 'reg%'
                                                 then '::oid' else '' end, ',' order by a.attnum)
                from pg_attribute a
                where a.attrelid = c.oid and a.attnum > 0 and not a.attisdropped)
        from pg_class c where relkind = 'r' and c.oid < 16384 order by 1""")
    for table, name, order, columns in tables:
        if name in SKIP:
            continue
        columns = columns.split(",")
        chosen = ", ".join(INSTEAD.get((name, c), f"t.{c}::text") for c in columns)
        # Functions by number: a name may stand for several.
        columns = [c.removesuffix("::oid") for c in columns]
        rows = db.must(f"select {chosen} from {table} t where {WHERE.get(name, 'true')} "
                       f"order by {order}")
        if rows:
            write(name, version, columns, rows)
    write("views", version, ["oid", "definition", "pretty"], db.must("""
        select oid::text, pg_get_viewdef(oid), pg_get_viewdef(oid, true) from pg_class
        where relkind = 'v' and oid < 16384 order by oid"""))
    write("defaults", version, ["oid", "definition"], db.must("""
        select oid::text, pg_get_expr(proargdefaults, 0) from pg_proc
        where proargdefaults is not null and oid < 16384 order by oid"""))
    write("checks", version, ["oid", "definition"], db.must("""
        select oid::text, pg_get_constraintdef(oid) from pg_constraint
        where contype = 'c' and oid < 16384 order by oid"""))
    del db
    server.must(f"drop database {FRESH} with (force)")


if __name__ == "__main__":
    main()
