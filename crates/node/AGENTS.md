# pscale-node: notes for agents

- Only wiring: a rule about SQL, commits or the wire belongs to the crate that it is about.
- The tick has its own thread, not a task: a runtime busy with long queries must not stop the clock
  that ends them.
- The clock ticks before the first commit is awaited, or that commit waits for ever.
- `master.key` is never made beside an existing log, and never logged.
- `scripts/server-oracle.sh --record` records `tests/psql/*.out` from Postgres 17.12.
