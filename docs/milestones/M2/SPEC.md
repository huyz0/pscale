# M2: the key-value core

**Roadmap:** [proposal §10](../../proposal.md): buckets, Raft txlog, folder, manifests, MVCC,
single-range transactions, simulator in CI. Exit: the simulator runs N seeds a night with fault
injection and loses no acknowledged commit.

M2 is built by four parallel tracks, each owning its own blocks below and its own AC range, so
their PRs merge without touching each other's lines: **Txlog** AC-1..19, **SST** AC-20..39,
**Cache and blob** AC-40..59, **MVCC and txn** AC-60..79. A track edits only its own blocks.

## Serves

**Txlog.** OQ-10, NFR-A3. *(track fills in)*

**SST.** OQ-17, OQ-18. *(track fills in)*

**Cache and blob.** OQ-34, OQ-19. *(track fills in)*

**MVCC and txn.** FR-X1, OQ-16, OQ-7. *(track fills in)*

## Delta

**Txlog.** *(track fills in)*

**SST.** *(track fills in)*

**Cache and blob.** *(track fills in)*

**MVCC and txn.** *(track fills in)*

## Acceptance criteria

**Txlog.**

**SST.**

**Cache and blob.**

**MVCC and txn.**

- AC-60: *(placeholder until the track's spec lands)* the MVCC and transaction crates hold the
  95% line floor in the gate.

## Test plan

**Txlog.** *(track fills in)*

**SST.** *(track fills in)*

**Cache and blob.** *(track fills in)*

**MVCC and txn.** *(track fills in)*

## Request budget

**Txlog.** *(track fills in)*

**SST.** *(track fills in)*

**Cache and blob.** *(track fills in)*

**MVCC and txn.** *(track fills in)*

## Performance budget

**Txlog.** *(track fills in)*

**SST.** *(track fills in)*

**Cache and blob.** *(track fills in)*

**MVCC and txn.** *(track fills in)*

## Risks

**Txlog.** *(track fills in)*

**SST.** *(track fills in)*

**Cache and blob.** *(track fills in)*

**MVCC and txn.** *(track fills in)*

## Tasks

**Txlog.** *(track fills in)*

**SST.** *(track fills in)*

**Cache and blob.** *(track fills in)*

**MVCC and txn.** *(track fills in)*
