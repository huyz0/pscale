# pscale

A Postgres-compatible distributed SQL database in Rust, designed for **10 million databases
on one cluster**, with **S3 as the only durable tier** for data and metadata, local NVMe and
memory as pure cache, and **one multi-threaded process per node**.

**Status: research and design. There is no code yet, on purpose.**

- [docs/proposal.md](docs/proposal.md): the proposal: design, decisions, open questions, roadmap.
- [docs/architecture.md](docs/architecture.md): v1.1, the high-level architecture: node anatomy, crate layers, key flows, and cost, reliability, performance, scalability and security, after five independent reviews.
- [docs/requirements.md](docs/requirements.md): the full functional and non-functional requirement list, compared with Postgres and the scalable Postgres-compatible systems, with priorities and checks.
- [docs/design/txlog-and-buckets.md](docs/design/txlog-and-buckets.md): v0.2 commit path, buckets plus a per-node Raft txlog.
- [docs/design/az-safety-and-reliability.md](docs/design/az-safety-and-reliability.md): v0.3, surviving an AZ loss plus one node, partitions, gray failure, corruption, deploys.
- [docs/design/acid.md](docs/design/acid.md): v0.5, full ACID with Postgres semantics, and what OceanBase teaches.
- [docs/design/storage-format.md](docs/design/storage-format.md): v0.6, the on-S3 table format: query by range with filters, fence pointers and zone maps, never download whole files.
- [docs/design/zone-replicas.md](docs/design/zone-replicas.md): v0.7, recent writes applied from the txlog into memory in every AZ; read-only queries served in-zone.
- [docs/design/routing-and-scale-out.md](docs/design/routing-and-scale-out.md): v0.8, statements forwarded to the leader, multi-node writes, distributed transactions and queries for very large databases.
- [docs/design/security.md](docs/design/security.md): v1.1, threat model, key hierarchy and nonces, node identity, tenant isolation in one process.
- [docs/design/test-strategy.md](docs/design/test-strategy.md): v1.1, simulation seams, the fault matrix and an oracle per layer.
- [docs/design/auto-tuning.md](docs/design/auto-tuning.md): v0.1, what tunes itself: merging, memory, index suggestions, and where machine learning is worth it.
- [docs/decisions.md](docs/decisions.md): v0.7, every open question decided, with evidence and what would reopen it.
- [docs/research/](docs/research/README.md): the evidence: TiDB, CockroachDB, Aurora, Aurora DSQL,
  Neon, FoundationDB/CloudKit, DynamoDB, Spanner, SlateDB, Turso and more.

## How it is built

By agents, end to end. [AGENTS.md](AGENTS.md) is the entry point for any agent or person;
[docs/principles.md](docs/principles.md) holds the engineering rules and
[docs/harness.md](docs/harness.md) the gates, skills and where each came from. Run
`scripts/setup-hooks.sh` once per clone and `scripts/gate.sh` before calling work done.

## Licence

Apache License 2.0. See [LICENSE](LICENSE).
