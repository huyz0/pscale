# pscale-txlog

A node's transaction log: every Raft group it votes in, over one `pscale-logstore` store, as a
sans-I/O `Node` driven by a `Host` (send, sync, apply, the config store).

- **Group commit:** records go into a group's open window; the `txlog.window` timer or 256 KiB
  closes it into one Raft entry. One flush per node covers every group's ready, and one batch
  per destination carries every group's messages.
- **Sealing** (security §3.2, OQ-50): each database's records of a window are one AES-256-GCM
  segment under `log_key(DEK, group, term, index)`, the same for 1,024 entries, with a nonce the crypto module chose, and
  associated data binding group, term, index, database and segment position. Followers open
  committed entries; a leader applies its own windows from the plaintext it sealed.
- **Large records** (OQ-109): one of 256 KiB or more is written into the buffer that it is sealed in and is an entry of
  its own. The leader keeps no second copy: it asks `Host::committed` whether the host knows it, and else opens the
  entry as a follower does.
- **Persistence:** a message Raft holds until its entries are durable goes out after the sync;
  with nothing to write it goes at once.
- **Membership:** a leader reads the config record, then Raft CASes it before entering and
  leaving joint consensus.
- **Recovery:** a voter that sees no leader for `recover_after_ticks` reads the config record
  and, if it is a voter there, drives a `Recoverer` (AZ safety §2, OQ-50).
- **Purge:** `Node::purge` drops entries the object store holds from Raft and the log store.
  `purge_below` waits for a member that lacks some, up to `Settings::retained_bytes` of log it has not got; one
  further behind begins anew at the purge point, and `Host::reset` has its caller rebuild the group's state.

Not here: the network transport and the config store client (the `Host`), folding entries to
the object store, and the MVCC engine on top (`pscale-txn`).

Design: [txlog and buckets](../../docs/design/txlog-and-buckets.md),
[AZ safety](../../docs/design/az-safety-and-reliability.md) §2,
[security](../../docs/design/security.md) §3.2; [decisions](../../docs/decisions.md) OQ-10,
OQ-42, OQ-50. Spec: [M2 txlog](../../docs/milestones/M2/txlog/SPEC.md).

Mutation testing of `wire.rs` (93 mutants, 2026-12-22): 6 are left. Five change how much `encode` reserves, one lets a
count past the first check that the bytes left cannot hold; decoding then refuses it at the first item missing.
