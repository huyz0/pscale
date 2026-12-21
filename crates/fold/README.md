# pscale-fold

Storage work that consumes a bucket's log: today, compaction of its SSTs.

- `compact::plan` picks a job from an `SstSet`: L0 into the run when L0's bytes reach
  `l0_ratio_pct` of the run they overlap or L0 holds `l0_files_max` files, else L0 into L0 at
  `l0_merge_files`. L0 inputs are always a contiguous run of seq; a job is bottom when its inputs
  are every SST touching its range.
- `compact::run` streams the inputs through a k-way merge, drops what no snapshot at or above
  the job's horizon can see (decision OQ-54), and writes zstd SSTs cut at database prefixes. It
  leaves out revoked databases (their rows stay in pinned entries) and data under manifest
  drops. The caller PUTs the outputs and applies `SstSet::replace` by CAS.

Not here yet: fold records and the SST build from the log, GC scheduling, the stateless
compactor pool.

Design: [storage format](../../docs/design/storage-format.md) §3, [architecture](../../docs/architecture.md)
§5.4, [decisions](../../docs/decisions.md) OQ-34, OQ-48, OQ-54; spec
[M2 compaction](../../docs/milestones/M2/compaction/SPEC.md).
