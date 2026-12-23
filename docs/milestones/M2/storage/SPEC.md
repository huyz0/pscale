# M2 part: the storage path

Part of [M2](../SPEC.md); owns AC-120..149.

## Serves

OQ-58 (the storage path), OQ-21 (a fold is logged and rebuilt identically), OQ-34 (fold triggers,
request budget), OQ-54 (the compaction horizon's contract), NFR-A3 (no
acknowledged commit lost), NFR-O9 (≤ 20 L0 files), NFR-L3 (cold read rounds), NFR-L7 (per core
against Postgres 17).

## Delta

Design: [storage format](../../../design/storage-format.md) §3 to §5,
[architecture](../../../architecture.md) §5.2 and §5.4, [model/README.md](../../../../model/README.md),
decision OQ-58.
- `pscale-sst`: `Scan` plans index partitions as it reaches them and grows its reads from one
  block, so a short scan of a large table reads little.
- `pscale-bucket`: a bucket is an active memtable, frozen parts and an optional `View`, the
  immutable file set of one manifest version, with `get` and a scan cursor that merges a memory
  overlay with the files; `Manifest` and the `ManifestStore` trait with its object-store form.
- `pscale-fold`: `flush` (frozen part to L0 SST), the `Folder` that runs flush, compaction, orphan
  retirement and deletion for one bucket against the object store.
- `pscale-txn`: `Engine` reads return a value or the view to ask; `Replica` logs and applies
  `Freeze`, `Installed` and `Compact` records, gates serving on the manifest, reports the oldest
  open snapshot and the purge point; keys over 8 KiB and values over 1 MiB fail with `54000`.
- Not here: rebuilding a follower behind the purge point (done since: M4 several nodes, AC-43), folding around a revoked database, txlog segments on the object store,
  folds held on NVMe during an outage, bucket handover, PITR and branch horizons, 2PC.

## Acceptance criteria

- AC-120: `scripts/model-check.sh`: `Flush.tla` passes in its four configurations and each of its
  seventeen rules turned off violates the invariant named for it.
- AC-121: Freeze: after a `Freeze` applied at index i, the frozen part holds exactly the commits of
  entries below i and the active part none, on leader and followers alike; a property over random
  histories compares reads, `latest`, `first_after` and scans of the bucket with a model map.
- AC-122: Drop: a frozen part goes only when covered by an applied `Installed` or the node's
  manifest, oldest first, and on a leader only when its own file set covers it and
  no open snapshot is below its newest commit; one of a transaction begun
  READ ONLY and not SERIALIZABLE does not hold it, and a row lock in such a transaction fails `25006`.
- AC-123: Manifest: encode and decode round-trip; one changed byte, another bucket's manifest, a
  lower epoch or a lower sequence number is refused; a node of a lower (epoch, term) neither writes
  it nor takes it for writing; an edit that names a retired id is refused; a CAS that lost returns the winner's manifest
  on reload; an ambiguous CAS is settled by reading back and never reported as committed or lost
  when it is not.
- AC-124: Merged point reads: random histories over three databases, flushed, compacted and read at
  every snapshot from the horizon on, equal a model map, whether the version is in the active part,
  a frozen part, L0 or the run; ≥ 1,000 cases.
- AC-125: Merged scans: the same histories, random ranges, own writes and deletes overlaid, chunk
  and batch limits from one row up: rows and order equal the model.
- AC-126: Requests of a point read, counted: 0 warm; cold with the manifest held, at most 3 rounds
  whatever the number of L0 files; an absent key past resident filters reads no block.
- AC-127: A scan stopped after one row of a table of ≥ 64 MiB reads at most one index partition and
  one data read per SST it touches (seen red with the whole-range plan).
- AC-128: Flush requests: one SST PUT and one manifest PUT, no GET, no LIST; a bucket with no
  commit since its last fold makes 0 requests however often `maintain` runs.
- AC-129: Fold triggers: at `storage.fold_bytes`, at `storage.fold_age` (15 min) and never earlier by
  age, and at the group's memory cap; past the cap a commit fails with `53200` and a later one
  succeeds once the fold is installed.
- AC-130: Two nodes that apply one log build SSTs with the ids and content digests `Installed`
  names, also when another term's leader installed them.
- AC-131: Compaction runs through the `Folder`: at ≥ 20 L0 files it merges into the run, its horizon
  is the lower of `folded_through` and the oldest open snapshot, and the set never holds more than
  20 L0 files, one job's side by side counted as one, at the end of a `maintain`.
- AC-132: Orphans: a leader killed, paused and later resumed, or elected again with a job
  of its earlier term still running, between any two requests of a flush
  or a compaction, then a second leader killed after a purge, leave no object that a later `maintain`
  does not adopt or delete, checked by listing the fake store; a resumed leader never makes the
  manifest name a deleted object.
- AC-133: Missing object: a read whose file set was compacted away by another leader answers from
  the current manifest, or fails with `40001` when the timestamp it reads files at is below the horizon, even if
  its snapshot is above it; never with a wrong row. Without a leader change no read is refused: a scan
  that outlives `storage.retire_after` across a fold, a drop and a compaction ends with every row. A leader
  elected again, with its old file set or a manifest GET of its earlier term still to arrive, reads
  every acknowledged commit.
- AC-134: Restart: a node that lost its memory replays its log from the purge point, loads the
  manifest and reads every acknowledged commit; the log holds no entry below the purge point.
- AC-135: Purge never passes a voter's or learner's matched index, an unfolded commit or the newest
  `Installed`; with one busy and one idle bucket the log keeps no more than the busy bucket's
  unfolded tail and the entries since the last `Installed`, also when the idle one was left with an
  unfinished `Compact` by an earlier leader. After a restart with a lagging clock
  and only one of two buckets loaded, no snapshot or commit is at or below a purged commit.
- AC-136: Simulation: three nodes, crashes, pauses, partitions, leader changes, clock skew and
  object-store faults (errors, ambiguous PUTs, delays) with flush and compaction running: no acknowledged commit lost,
  every history accepted by the dependency-graph checker, ≥ 200 seeds in the gate and ≥ 1,000
  by its ignored long sweep, the count recorded in VERIFIED.md.
- AC-137: Postgres oracle: Postgres 17's transcripts of seeded transactions replayed through the
  engine with flush and compaction at random points read the same rows, and Hermitage's matrix
  gives the same outcomes with every table's rows in files.
- AC-138: End to end over RustFS and the GCS emulator: write, flush, compact, restart, read.
- AC-139: Benchmarks with allocation counts: point read from memory, from files (warm), and of an
  absent key; scan from files alone and with a memory overlay; flush. Against Postgres 17 on the
  same machine: point read vs index probe, scan vs sequential scan, flush vs `COPY` with a primary
  key; each ≥ 1×, goal 2×; numbers and the profile's top
  frames recorded in VERIFIED.md.
- AC-140: `cargo mutants` over the new code: every mutant caught or listed as equivalent with its
  reason; each crate holds the 95% line floor.
- AC-141: The `pscale` binary with `--store s3://BUCKET` or `gs://BUCKET`: SQL rows past
  `--data-memory` go to files and come back through scans, key and index reads, checks of unique
  keys, a restart and a `SIGKILL`, over RustFS and the GCS emulator. The data directory is held to
  the store it began with: started without it, with another, or with an emptied one the node
  answers with an error, never without the rows. So does the one of two nodes with one directory's
  data that writes files second, and it loses none of its own commits. No LIST.

## Test plan

Written first and seen failing: AC-121, AC-124 and AC-125 against a model map; AC-122, AC-133 and
AC-135 with each of the model's rules removed from the code in turn, by a test switch, so that the
simulator is known to be able to see the loss; AC-123 by bit flips and a second writer; AC-126 to
AC-128 by the blob meter's exact counts; AC-132 by a store that stops after the n-th request, for
every n; AC-137's oracle is Postgres, recorded by the existing scripts.

## Request budget

Flush: 2 PUT. Compaction: its input reads (each block once), one PUT an output, one manifest PUT;
one DELETE per replaced or orphaned object, once. New leader: 1 GET per bucket touched, and 1 GET and 1 PUT per bucket
left with an unfinished `Compact`. Reads: storage format §4. No
LIST anywhere. Nothing per database or per elapsed time; an idle bucket makes none.

## Performance budget

Point read, version in memory: ≤ 10% over today's engine read. Warm from files: ≤ 2.45 µs, and ≥ 1× Postgres
17's index probe on the same machine, goal 2× (OQ-67). Scan from files: ≥ 1× Postgres 17's sequential scan per row,
goal 2×, no allocation per row. Flush: ≥ 1× `COPY` into a table with a primary key. The engine's
lock is held for no work that grows with the size of a fold.

## Risks

A frozen part dropped early, or a horizon set high, loses rows silently: the model, the simulator
and planted failures. A long snapshot pins memory: bounded by the cap and `53200`. A lagging
follower pins the log up to `txlog.retained_bytes`, then begins anew (M4 several nodes, AC-43).

## Tasks

M2.120 this spec, OQ-58 and `Flush.tla` (AC-120). M2.121 bucket parts, manifest and view (AC-121 to
AC-127). M2.122 flush and the `Folder`, with the manifest drop
of a key range that `DROP TABLE` needs (AC-128, AC-130 to AC-132). M2.123 the engine and replica on
the storage path (AC-129, AC-133 to AC-136). M2.124 Postgres oracle, RustFS and GCS, benchmarks,
profiles and mutation testing (AC-137 to AC-140). M2.125 the node on an object store (AC-141).
