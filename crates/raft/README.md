# pscale-raft

Raft for one txlog group, as a sans-I/O state machine: one `Raft` per voter, driven by
`pscale-txlog`.

- **Elections:** pre-vote and check-quorum, randomized timeouts (OQ-35 defaults: election
  105 ticks, heartbeat 15, lease 90 at a 10 ms tick), a vote refused while a lease is held unless the
  candidate was sent `TimeoutNow`. A new leader appends a no-op and commits only entries of its
  own term by count.
- **Replication:** probe then pipelined appends, at most `max_inflight` in flight and
  `max_append_bytes` each; one shared entry slice per broadcast. An entry costs a follower one
  message and one answer; what is committed goes with the next entry or at the next tick (OQ-83). A leader counts its own copy
  only once durable. Six voters, two per AZ, commit on four.
- **Membership:** joint consensus, one change at a time, learners, which the caller promotes
  once `matched` shows them caught up; at most `MAX_VOTERS` (16) voters; the config record is CASed before the joint entry and before leaving joint (OQ-50), and
  a refused CAS makes the leader step down.
- **Leader transfer** and **reads:** ReadIndex by a heartbeat round, and lease reads timed from
  the send time of a heartbeat a quorum acknowledged.
- **Recovery** (AZ safety §2): a `Recoverer` asks who is willing, claims the next epoch in the
  config record by CAS, gathers promises of it from at least `min_recoverers(n)` survivors, has them adopt the longest reported log, CASes the config
  record to the survivors with a higher term and installs it. A promise fences the old epoch,
  stops a promised leader and binds the voter to one recoverer; a later claimed epoch outranks it, and a leader
  whose voter is left bound by a recovery that came to nothing frees it with a CAS of the record (`Refused`, `Release`).
  One that adopted for a recovery that won, and never got its install, is taken in by the new leader (`Refused`, `Admit`).
- **Behind the purge point:** a leader that no longer has what a member lacks sends `Reset`, where its own log begins; the
  member drops its log and begins there (`Ready::reset`: its caller rebuilds what it keeps from the log).

Not here: storage (`pscale-logstore`), sealing, batching and transport (`pscale-txlog`),
trace validation against the model (M3), chunking of the
recovery `Adopt` message (it carries the chosen log's tail above the target's match in one
message; the transport bounds it).

Design: [txlog and buckets](../../docs/design/txlog-and-buckets.md),
[AZ safety](../../docs/design/az-safety-and-reliability.md) §2;
[decisions](../../docs/decisions.md) OQ-10, OQ-12, OQ-35, OQ-50. Spec:
[M2 txlog](../../docs/milestones/M2/txlog/SPEC.md). Tests: `tests/safety.rs` (seeded fault
sweeps), `tests/figure8.rs`, `tests/rules.rs`, `tests/membership.rs`, `tests/recovery.rs`,
`tests/release.rs`, `tests/edges.rs`.
