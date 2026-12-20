# M1: protocol models and the simulator skeleton

**Roadmap:** [proposal §10](../../proposal.md): a TLA+ model of the txlog, bucket ownership,
fencing and failover, and a deterministic simulator skeleton. Exit: the model checker finds no
lost acknowledged commit under leader change, partition and replica loss.

## Serves

- OQ-12 (recovery after AZ+1, to be verified by this model) and OQ-2 (bucket handover).
- NFR-A3 (AZ loss plus one node, RPO 0) and NFR-C3 (TLA+ models checked in CI).
- OQ-39 and NFR-C1 (deterministic simulation, at least 100 seeds per CI run), fed by OQ-41's
  profiles.

## Delta

- New: `model/` with two TLA+ specifications and `scripts/model-check.sh`, which checks each
  and then checks that removing each rule the design relies on makes TLC find a violation.
- New: crate `pscale-sim` (layer 0 in [architecture](../../architecture.md)): virtual time,
  seeded entropy, profile-driven network and disk, faults, a trace hash, and a quorum-append
  scenario with an oracle. The first crate, so the workspace, toolchain pin and lints land here.
- New: `scripts/check-rust.py` refuses the raw sources of nondeterminism outside `pscale-sim`
  ([test strategy](../../design/test-strategy.md) §2).
- Changed: [AZ safety](../../design/az-safety-and-reliability.md) §2 recovery rules 3 and 4, by
  what the model found (AC-5).
- Not here: elections, terms and logs in the simulator (the model covers them; the real txlog
  in M2 runs in the simulator), the spawn, file-system, object-store, KMS and CA traits, TLA+
  trace validation against simulator traces, and the 2PC model (M4).

## Acceptance criteria

- AC-1: TxlogRecovery: TLC explores every state of six voters in two configurations and finds
  no acknowledged commit lost, contradicted, or missing from a current leader: Raft alone with
  five terms, two entries and two values (`TxlogRaft.cfg`), and up to three voters lost with
  racing recoverers, a partitioned old leader and survivors whose logs differ
  (`TxlogRecovery.cfg`).
- AC-2: Each rule turned off, checked against the invariant it protects alone, makes TLC report
  it violated: Raft's current-term commit rule and majority commit break `AckedAgree` in the Raft
  configuration; majority commit, the promise, three recoverers and survivors persisting the
  chosen log break `AckSurvives` in the recovery one.
- AC-3: BucketHandover: no acknowledged commit is lost, the new owner never commits at or below a
  timestamp the old owner served a read at, and it commits above every commit the old owner
  acknowledged; each of its four rules turned off (reject after close, fold before the manifest
  CAS, the timestamp floor, the floor covering writes) makes TLC report the invariant it protects
  violated.
- AC-4: TxlogRecovery's recovery configuration passes with racing recoverers sharing survivors,
  and with a second value so survivors' logs differ by last term as well as length (`--deep`).
- AC-5: The design states every rule the model needed, and decisions.md records what the model
  found under OQ-12.
- AC-6: Two runs of one seed give identical traces (hash and text); two seeds differ.
- AC-7: The repository's profiles parse, are labelled provisional, and drive the world's
  network and disk latencies.
- AC-8: At least 100 seeds per run of the quorum scenario with 2% loss, 2% duplication and a
  seeded partition: no commit has fewer than four durable copies by the world's record, and the
  oracle reports a leader that commits on three.
- AC-9: The tree check refuses `Instant::now`, `SystemTime::now`, `thread_rng`, `rand::random`,
  `tokio::spawn`, `thread::spawn`, `RandomState` and default-hasher `HashMap`/`HashSet`
  constructors in any Rust file outside a reviewed list of runtime-edge files, each with its
  reason (the simulator itself is held to it too), with planted violations in the self-test.
- AC-10: CI runs `scripts/model-check.sh` on every PR.
- AC-11: `pscale-sim` holds the 95% line floor in the gate.

## Test plan

- AC-1, AC-3: TLC with the checked-in configurations; the invariants are `NoLostAck` (both) and
  `NoWriteBelowRead`. Wrong behaviour caught: any interleaving that acknowledges a commit a later
  leader or owner does not have.
- AC-2, AC-3: the mutant runs of `scripts/model-check.sh`: a spec whose invariants cannot fail
  would pass them, and the script refuses that.
- AC-6: `one_seed_reproduces_exactly`; catches iteration-order, real-clock or unseeded
  randomness leaking into the world. `stream_is_pinned` catches a silent generator change.
- AC-7: `repository_profiles_parse_and_are_provisional`, `profile_orders_the_substrate_as_substrate_md_does`,
  `healthy_group_commits_every_write_after_a_cross_az_round_trip`.
- AC-8: `seed_sweep_with_loss_duplication_and_partitions_never_acks_unsafely` and
  `a_quorum_rule_off_by_one_is_caught_by_the_oracle`.
- AC-9: `scripts/selftest-checks.py`'s planted `Instant::now` in a non-sim crate.

## Request budget

Unchanged: no object-store path. The simulator's S3 latencies are profile data only.

## Performance budget

No product hot path. `pscale-sim` is test infrastructure and says so in its manifest (`cold`).
Its one throughput that matters is seeds per core-hour against NFR-C1's nightly budget (10⁴ full
seeds in ~200 core-hours, test strategy §8); the quorum sweep's runtime is recorded in
VERIFIED.md, and a benchmark arrives with the full-node simulation, where that budget binds.

## Risks

- The recovery model is checked only at small bounds (one entry, one or two values, three terms,
  one recovery); Raft alone at five terms and two entries. A bug needing a longer log, more
  terms during recovery or two recoveries would pass, and in CI's recovery configuration no two
  commits can conflict. Two recoveries in a row are
  M7 game-day territory; the bound is stated in model/README.md.
- Atomic election and recovery steps hide message-level races. TLA+ trace validation against
  the real txlog's simulator traces (M2) is what closes that gap.
- The quorum scenario has no terms; its value is the world and the oracle pattern, not the
  protocol.

## Tasks

- M1.1: the TLA+ models, `scripts/model-check.sh`, the design and decision updates, CI job.
- M1.2: `pscale-sim`, the workspace, the nondeterminism tree check.
