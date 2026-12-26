# M4: multi-group transactions and splits

**Roadmap:** [proposal §10](../../proposal.md): OceanBase-style 2PC, bucket split and merge,
load-based splitting, hash colocation, scatter-gather queries. Exit: Elle list-append and
rw-register and the Jepsen bank, under node, AZ and clock faults, show no anomaly beyond the
level's.

M4 is built in parts. Each writes its own part spec, with every section and the size caps of a
milestone spec, and owns an AC range so ids never collide: **Two-phase commit** AC-1..29,
**Several nodes** AC-30..44 (node-to-node transport, a server of several nodes, sessions relayed to
the group that leads their database), **Spread databases** AC-45..59 (one database's tables in several
groups), **Serializable across groups**
AC-60..79 (timestamp ordering, OQ-16, OQ-79), **Small databases** AC-80..89 (what one that is whole in a group pays for
the cluster, OQ-83), **Distributed joins** AC-90..139 (colocation, reference tables, fragments, OQ-102, OQ-103, OQ-108), later parts (splits, automatic spread) from AC-140. A part adds its row below when its spec is written.

## Parts

| Part | Track | Crates |
|---|---|---|
| [two-phase](two-phase/SPEC.md) | Atomic commit across txlog groups (OQ-65) | `pscale-txn`, `pscale-clock`, `pscale-bucket`, `pscale-fold` |
| [several-nodes](several-nodes/SPEC.md) | A server of several nodes (OQ-69) | `pscale-rpc`, `pscale-store`, `pscale-catalog`, `pscale-gateway`, `pscale-node` |
| [spread-databases](spread-databases/SPEC.md) | SQL transactions over tables in several groups (OQ-69) | `pscale-txn`, `pscale-store`, `pscale-catalog`, `pscale-gateway` |
| [serializable](serializable/SPEC.md) | SERIALIZABLE in a spread database (OQ-79) | `pscale-txn`, `pscale-store`, `pscale-gateway` |
| [whole](whole/SPEC.md) | A small database in a large cluster (OQ-83) | `pscale-raft`, `pscale-wire`, `pscale-relay`, `pscale-node` |
| [joins](joins/SPEC.md) | Hash partitions, reference tables, query fragments (OQ-102, OQ-103, OQ-108) | `pscale-exec`, `pscale-sql`, `pscale-catalog`, `pscale-gateway`, `pscale-store`, `pscale-node`, `pscale-syscat` |
