# pscale-syscat

Postgres's system catalogs without a table behind them (decision OQ-90).

- `pg/`: the rows of `pg_catalog` that every database has, recorded from Postgres 17.12 by
  `scripts/pg-syscat.py`, and the text of the system views.
- `Directory`: the objects a session can name: those, and the tables and indexes of the catalog that its
  statement sees. The session tells it of each statement's catalog; the names of its relations are gathered
  when the first is asked for.
- `Path`: a `Directory` under a `search_path`, which reads and writes `regclass`, `regtype`, `regproc` and
  the like as Postgres's `regproc.c` does.

Tests: `crates/gateway/tests/oracle/regs.txt` compares names in both directions with Postgres 17's.
Benchmark: `benches/names.rs`.
