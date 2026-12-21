# M3: wire protocol and a SQL subset

**Roadmap:** [proposal §10](../../proposal.md): pgprox-proto, pg_query, planner, executor for
CRUD; gateway forwarding to the leader; per-database catalog; RC, RR and in-group SSI. Exit: psql,
pgx and psycopg 3 connect and run CRUD; Postgres's isolation specs and Hermitage match Postgres's
outputs at all three levels; the per-core comparison with Postgres 17 on the same instance shows
every core path ≥ 1× (NFR-L7).

M3 is built by parallel tracks, each with its own part spec and AC range so ids never collide:
**Wire** AC-1..29, **SQL** AC-30..59, **Executor** AC-60..89; later parts take AC-90 onward. A
track adds its row below with its part. Starting citations: Wire FR-W1, OQ-24; SQL FR-X1;
Executor NFR-L7.

## Parts

| Part | Track | Crates |
|---|---|---|
| [wire](wire/SPEC.md) | Postgres wire protocol front end | `pscale-wire` |
