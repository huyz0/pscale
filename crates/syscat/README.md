# pscale-syscat

Postgres's system catalogs without a table behind them (decision OQ-90).

- `pg/`: the rows of `pg_catalog` that every database has, recorded from Postgres 17.12 by
  `scripts/pg-syscat.py`, and the text of the system views.
- `Directory`: the objects a session can name: those, and the tables, views, indexes and sequences of the catalog that its
  statement sees. The session tells it of each statement's catalog; the names of its relations are gathered
  when the first is asked for.
- `Path`: a `Directory` under a `search_path`, which reads and writes `regclass`, `regtype`, `regproc` and
  the like as Postgres's `regproc.c` does.
- `Reader`: the system tables of one statement, read by a scan, a range of keys or a list of them. A row of
  the recorded ones is stored already; a row of the database's own objects is made when it is read, and a
  lookup by the number of an object makes that object's rows alone.
- `view()`: the text of a system view, which the binder puts where the view's name stands.

What the rows of a user's objects have otherwise than Postgres 17's, beside their numbers:

- The row type of a table or view has the number of that, and there is no type of arrays of it: an array of its
  rows is a `record[]`. No column can have a row type yet.
- `reltoastrelid`, `relfrozenxid` and `relminmxid` are 0: the server keeps long values where the row is.
- `pg_class.relfilenode` stays the relation's own number, also after `ALTER SEQUENCE ... RESTART`.
- `pg_constraint.oid` is the number of the constraint's index, but for a `CHECK` or a foreign key, which have their own; and `pg_attrdef.oid` holds for one statement:
  the catalog keeps no number of it.
- `pg_attrdef.adbin` and `pg_constraint.conbin` name the expression (`{DEFAULT table column}`, `{CHECK table number}`) where Postgres has its
  tree. `pg_get_expr` prints it from the catalog.
- `pg_class.relhastriggers` is false again once the last foreign key has gone.
- `pg_depend` has their rows, with what a query or a default depends on left out where the server has no such object. The rule of a view depends on the
  columns that it reads of a table, but on all of a view or a sequence. What it reads of the system's own views is left out.
- `pg_rewrite` has the rule of each view, whose number is the view's with the highest bit set, without its trees. `pg_get_viewdef` writes them from the stored query (`show` in `crates/sql`), and the system's own views from Postgres's recorded text or, in lines of another length, in the same way; there it refuses (`0A000`) those of `information_schema` and others that read what this server has not. A user's view that casts to a domain of `information_schema` is written without that cast.
- `pg_relation_is_updatable` and `pg_column_is_updatable` answer for a user's views as Postgres does. The defaults of a view's columns are in `pg_attrdef`.
- A column of privileges (`relacl` and the like) is null in every row, also in the recorded ones: nobody is granted
  anything here. `aclexplode` and the `has_..._privilege` functions tell the rights that Postgres's defaults give.
  So `information_schema`'s views of privileges say of a function that everyone may call it, where Postgres keeps
  some (`lo_export`) to the superuser; `has_function_privilege` knows them.
- `has_database_privilege` by number takes every number for the session's own database.
- Functions of `information_schema` are found by their schema's name only, also if `search_path` has it, and
  `_pg_expandarray`, like every function of several columns, by its fields or in `FROM`, not as a whole record.
- The columns of `information_schema` are of its domains as far as a client is told of a column's type. A cast to one
  gives its base type unchecked, `pg_typeof` names that, and a table has no column of one.
- Nobody counts scans, rows or blocks: `pg_stat_get_...` say 0 and no time, as Postgres does with `track_counts` off. Whether a session or a
  lock is there is not told either: `pg_stat_activity`, `pg_locks` and `pg_stat_database` are refused.
- `pg_settings.boot_val` is what the server begins with: UTF8 for the encodings and UTC for `TimeZone`, where Postgres's own code has
  `SQL_ASCII` and GMT.
- `pg_attribute.attmissingval` is `text`, always null, and `atthasmissing` always false.

Beside Postgres's, `own_view` has `pscale.index_suggestions` and `pscale.unused_indexes` (decision OQ-112): found by those names in a query, in no catalog.

Tests: `tests/reader.rs` reads the same rows in every way there is. In `crates/gateway/tests/oracle/`,
`catalogs.txt`, `shown.txt`, `describe.txt`, `rights.txt` and `standard.txt` (`information_schema`) compare rows, and the functions over them, with Postgres 17's, and
`regs.txt` names in both directions.
Benchmarks: `benches/names.rs`, `benches/tables.rs`.
