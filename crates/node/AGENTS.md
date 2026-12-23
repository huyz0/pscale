# pscale-node: notes for agents

- Only wiring: a rule about SQL, commits or the wire belongs to the crate that it is about.
- The tick has its own thread, not a task: a runtime busy with long queries must not stop the clock
  that ends them.
- The clock ticks before the first commit is awaited, or that commit waits for ever.
- The file thread is separate from the tick and the sessions: building a file takes a core for
  seconds.
- `store` is written and synced before anything can be folded: a log whose rows went to an object
  store must never open without it.
- `master.key` is never made beside an existing log, and never logged.
- The network holds the store and the store the way to the network: `Links` keeps only a weak one, or a node
  never ends.
- `scripts/server-oracle.sh --record` records `tests/psql/*.out` from Postgres 17.12.
