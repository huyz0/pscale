# pscale-catalog

What a database's tables are and where their rows live (decision OQ-57).

- `key`: the order-preserving keys of rows and index entries. Comparing keys as bytes compares the
  values as Postgres's btree does, nulls last; `range` turns an index scan's ends into keys.
- `entry`: the keys of one row, its own and one per index, and the way back from an entry to its row.
- `Database`: the catalog as ordinary rows (`stored.rs` lists its tables), read as a `Snapshot` at a
  view and cached by version; `CREATE TABLE`, `CREATE INDEX` and `DROP TABLE` as writes of the
  transaction that runs them. `TxnCatalog` is the catalog as one transaction sees it, its own
  uncommitted definitions included.
- A table of a spread database may lie in another group than the catalog (decision OQ-69): its rows, its
  indexes and its lock are there, reached through `Txn::at`.
- `Directory`: the server's databases by name, each with its id and the group it is in. It lies in
  group 1.

A change of the catalog reads all of it again, in proportion to the tables of that database. The
sessions of a database share one copy of each version in use, read by one of them; a transaction
with definitions of its own holds a copy more until it ends. A definition retries that read when
another session's definition commits during it. An index build holds all its entries in one
transaction, bounded by `max_write_bytes`.

Databases of one node that define the same have one copy of it (`shared.rs`, decision OQ-122): a committed catalog
is compared, table by table and as a whole, with those in memory, ids included. So nothing in `Defined` may be changed in place, and what
is a database's own but no part of its schema, as comments are, goes beside it in `Snapshot`.

Ids come from `ids.rs`: `take_id` notes who took one, and those that only rolled back transactions had are given out again, as are those that
`IF NOT EXISTS` had no use for. So what is kept in memory by the id of a relation that is not committed must be cleared by a rollback, as the gateway does
with `currval`, or do no harm if another relation gets the id, as the sizes and counts that plans are chosen by.

A sequence is a definition and a state, each a row: the state is moved on 32 numbers or more at a
time by transactions of its own (`numbers.rs`), and the numbers up to it are given out from memory. A
transaction that made or changed a sequence keeps its state to itself and writes it before `COMMIT`.
`depend.rs` knows which defaults and checks name which relation, for `DROP`.

`ALTER TABLE` (`alter.rs`) does its steps one after another on the table as the step before left it,
and returns which conditions the caller has to test the rows for. A dropped column stays where it is
with an empty name, since rows hold its values. An added one is after all others, the hidden row id
included; the rows that are there do not have it, and `TableRef::short` says what they read as
(`pscale_exec::row::Short`). Rows that are written anew (`alter/rewrite.rs`) go under another number, `TableDef::heap`, and
the table keeps its own. Without a primary key the last column was once the hidden row id; one that a key
took the place of stays, empty, and `ColumnDef::was_row_id` tells it from a dropped column. Who reads rows not through a plan completes them himself. `sight.rs` keeps from a transaction with an older
snapshot what holds only for newer rows: indexes, and `NOT NULL`s.

A default is stored as text that reads the same in every session: a date or time in it is read
once, by the session that defines it. The condition of a `CHECK` is stored likewise, without the name of
its table, and a table has its checks in the order of their names, in which they are tested. Making
up a name for one reads the whole catalog, to be unlike the other constraints of the schema.

A foreign key lies with the table that refers (`Table::foreign`); `Table::referred` has those that refer to a
table. Rows of the catalog say which table and which index each needs, for `DROP` (`depend.rs`). Whoever adds
one is told by `Altered::foreign` to test the rows that are there. Whoever writes a table's rows anew locks the
tables that refer to it.

A view (`view.rs`) is the text of its query, and rows that say which relations, columns and keys its names
stood for. `Snapshot::view_with` gives all that to the binder, which looks the names up there first. `create_view`
is told by the binder what the query needs, and `hold_needed` locks it. `depend.rs` finds what falls with
a table, column or key, views that read views included, in the order in which Postgres tells of it. A view's columns can
have defaults (`alter/view.rs`), kept as text like a table's; they stay when the view is replaced or a column renamed.

A schema (`schema.rs`) is a row by its name; `public` has one only once it was changed. Who makes something in it holds
its row `KEY SHARE` (`creation_schema`), who drops, renames or gives it away `UPDATE`, and then the lock of each relation in it.
Relations are stored by their schema's name, so `schema/moved.rs` writes them again for a rename.

Tests: `tests/schema.rs` looks for what is left in the store of schemas and of what is moved between them; `tests/define.rs` runs definitions in concurrent sessions over a store; `tests/spread.rs` loses a node
at each step of a definition's commit over two groups;
`tests/shared.rs` compares shared catalogs with ones read by themselves;
`tests/sequences.rs` takes numbers in sessions at once, while definitions change the sequence;
`tests/views.rs` makes views while others drop and rename what they read;
`tests/alter.rs` and `tests/foreign.rs` look for what `ALTER TABLE` leaves behind;
`tests/ddl_oracle.rs` compares the answer of each statement in `tests/oracle/ddl.sql` with
Postgres 17's (recorded with `scripts/pg-oracle.py record`); `tests/defaults.rs` stored defaults;
`tests/key_order.rs` against the order Postgres 17 gives random and edge values of every
executed type (recorded; the file says how to record again), `tests/key_range.rs` ranges against
the comparisons they stand for. Benchmark: `benches/key.rs`.
