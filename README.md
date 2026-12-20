# pscale

A Postgres-compatible distributed SQL database in Rust, designed for **10 million databases
on one cluster**, with **S3 as the only durable tier** for data and metadata, local NVMe and
memory as pure cache, and **one multi-threaded process per node**.

**Status: research and design. There is no code yet, on purpose.**

- [docs/proposal.md](docs/proposal.md): the proposal: design, decisions, open questions, roadmap.
- [docs/research/](docs/research/README.md): the evidence: TiDB, CockroachDB, Aurora, Aurora DSQL,
  Neon, FoundationDB/CloudKit, DynamoDB, Spanner, SlateDB, Turso and more.

## Licence

Apache License 2.0. See [LICENSE](LICENSE).
