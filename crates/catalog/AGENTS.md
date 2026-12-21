# pscale-catalog: notes for agents

- The key encoding is a stored format: changing it makes existing data unreadable. A new type's
  encoding needs a section in `tests/fixtures/key_order.txt`, recorded from Postgres.
- A key decodes to an equal value, not always the same one (`1.00` comes back as `1`, `-0` as
  `0`): read values from the row, never from its key.
- The columns of the catalog's own tables (`stored.rs`) are a stored format too: a change raises
  `FORMAT`.
- The checks of a definition come in Postgres's order: add the statement that shows it to
  `tests/oracle/ddl.sql` before changing it.
- A name is a unique row: take it with `claim`, before any other write of a definition. Deleting a
  name, as any unique entry, takes its `Update` lock first.
- An index's id is written nowhere before the table's lock is held: a writer that got the lock
  first maintains only the indexes it saw.
- The newest catalog is not the snapshot's: at REPEATABLE READ and SERIALIZABLE a plan must not use
  an index made after the snapshot (`TxnCatalog::at` hides it), but writes must maintain it
  (`Table::indexes`).
