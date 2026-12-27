# pscale-fold

Storage work that consumes a bucket's log: folding its frozen memory into SSTs, compacting them
and deleting what no manifest names (decision OQ-58).

- `maintain` is one round of a leader's work on a bucket, over a `Host` (the node's engine and
  log): freeze when due, fold, compact, log the install record, sweep. A bucket with nothing new
  makes no request.
- `Folder` does the object-store half under one `Tenure`, a term this node leads: it PUTs SSTs
  under ids derived from a logged random base, and edits the manifest by compare-and-swap.
- `Record` is what goes into the log; `Ledger` is what every node keeps from it: which freezes are
  folded, from where the log is still needed, and which objects a leader may have left behind.
- `folder/refuse.rs` says what follows when a file does not pass its check: the lead moves once, and a merge that
  fails on every node holds nobody up.
- `flush::flush` builds the L0 SST of one frozen part, a pure function of its rows.

- `compact::plan` picks a job from an `SstSet`: L0 into the run when L0's bytes reach
  `l0_ratio_pct` of the run they overlap or L0 holds `l0_files_max` files, else `l0_merge_files`
  neighbours in L0 that are alike in size (`l0_alike_pct`) into one. L0 inputs are always a contiguous run of seq; a job is bottom when its inputs
  are every SST touching its range.
- `compact::dead` says when dead rows alone are worth a merge, from the files' counts and timestamps (OQ-95),
  so that rows deleted from a bucket nobody writes to go as well.
- `compact::reads` picks the merge that reads have paid for by what they did in vain (`pscale_bucket::Waste`).
- `compact::run` streams the inputs through a k-way merge, drops what no snapshot at or above
  the job's horizon can see (decision OQ-54), and writes zstd SSTs cut at database prefixes. It
  leaves out revoked databases (their rows stay in pinned entries) and data under manifest
  drops. It reads each output again before it hands it over, and compares sums (OQ-121). The caller PUTs the outputs and applies `SstSet::replace` by CAS.

`Files` keeps a bucket's files on one node from leadership to leadership: the manifest a new leader
starts from, its folder, and reads whose objects another leader deleted.

Not here yet: the stateless compactor pool.

Design: [storage format](../../docs/design/storage-format.md) §3, [architecture](../../docs/architecture.md)
§5.4, [decisions](../../docs/decisions.md) OQ-34, OQ-48, OQ-54, OQ-58;
specs [M2 compaction](../../docs/milestones/M2/compaction/SPEC.md),
[M2 storage](../../docs/milestones/M2/storage/SPEC.md),
[M2 upkeep](../../docs/milestones/M2/upkeep/SPEC.md) and [M2 checked](../../docs/milestones/M2/checked/SPEC.md).
