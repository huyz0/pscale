# pscale-exec: notes for agents

- Postgres 17 is the oracle: a type, result type, error code or ordering rule matches what
  Postgres 17 does, and a test says which Postgres behaviour it reproduces.
- The plan, expression and type definitions are the SQL track's interface: `pscale-sql` depends
  on this crate. Add variants; change or remove one only together with the planner.
- No dependency on Raft, the txlog, the wire or the SQL crates.
- Hot paths follow the `performance` skill: batches, no per-row allocation, a benchmark per path.
