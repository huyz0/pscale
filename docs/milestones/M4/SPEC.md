# M4: multi-group transactions and splits

**Roadmap:** [proposal §10](../../proposal.md): OceanBase-style 2PC, bucket split and merge,
load-based splitting, hash colocation, scatter-gather queries. Exit: Elle list-append and
rw-register and the Jepsen bank, under node, AZ and clock faults, show no anomaly beyond the
level's.

M4 is built in parts. Each writes its own part spec, with every section and the size caps of a
milestone spec, and owns an AC range so ids never collide: **Two-phase commit** AC-1..29,
**Several nodes** AC-30..59 (node-to-node transport, a server of several nodes, statements routed to
the group that leads their rows, a database spread over groups), **Serializable across groups**
AC-60..79 (timestamp ordering, OQ-16), later parts (splits, colocation, distributed queries) from
AC-80. A part adds its row below when its spec is written.

## Parts

| Part | Track | Crates |
|---|---|---|
| [two-phase](two-phase/SPEC.md) | Atomic commit across txlog groups (OQ-65) | `pscale-txn`, `pscale-clock`, `pscale-bucket`, `pscale-fold` |
| [several-nodes](several-nodes/SPEC.md) | A server of several nodes, a database over several groups (OQ-69) | `pscale-rpc`, `pscale-store`, `pscale-catalog`, `pscale-gateway`, `pscale-node` |
