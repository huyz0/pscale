# M2 part: compaction

Part of [M2](../SPEC.md); owns AC-100..119.

## Serves

OQ-54 (the compaction rules), OQ-48 (zstd decoded in managed memory, revoked databases excluded),
OQ-34 (pooled SSTs cut at database prefixes, L0 tiered), OQ-21 (outputs rebuilt identically by
zone replicas), OQ-17 and OQ-18 (the SST format the outputs keep), NFR-O9 (≤ 20 L0 files, space
amplification), NFR-X3 (revocation), NFR-L7 (per core against Postgres 17).

## Delta

Design: [storage format](../../../design/storage-format.md) §2 and §3,
[architecture](../../../architecture.md) §5.4 step 5, [security](../../../design/security.md)
§3.5, [model/README.md](../../../../model/README.md), decisions OQ-34, OQ-48 and OQ-54.
- `pscale-sst`: zstd sections decode on a context placed in the `Out`'s managed workspace
  (`ZSTD_initStaticDCtx` over `ZSTD_estimateDCtxSize` bytes, 96,000 at zstd 1.6.0), never on the
  heap; `Out` gains the workspace and `pscale-cache`'s `PageSink` holds it in managed pages,
  zeroed when the decode ends. This closes OQ-48's zstd gap before any compaction writes zstd.
- `pscale-sst`: a block cursor that keeps its position without borrowing the block, so a merge
  holds one per input; `SstSet::replace`, the manifest edit of a compaction.
- New crate `pscale-fold` (layer 3), module `compact`: `plan` picks a job from an `SstSet`
  (L0 into L0, or L0 into the run), `run` streams its inputs through a k-way merge, applies the
  GC rules of OQ-54 at the job's horizon, and writes zstd outputs cut at database prefixes
  through `SstWriter`; the caller supplies the `Sections` of each input, the output sinks and
  ids, and PUTs and CASes. The fold record and its SST build, GC scheduling and the
  stateless-compactor pool are not here (the fold track and M5); neither is any Raft log use.
- `model/Compaction.tla`: compaction against concurrent folds, commits logged out of timestamp
  order and a moving horizon.

## Acceptance criteria

- AC-100: A zstd section decoded through an `Out` allocates nothing on the heap: a counting
  allocator sees 0 allocations across the decode of a 32 KiB zstd block into a supplied page and
  workspace (seen red on the heap context). The static path equals `zstd::bulk` on random
  payloads; a workspace smaller than `ZSTD_estimateDCtxSize` is refused, never used.
- AC-101: Through `pscale-cache`, a zstd section's workspace is a managed page: the cache's page
  bytes rise by the workspace during the decode and fall back after it, and the freed workspace
  pages are zero when handed out again.
- AC-102: GC model property: random histories (two databases, two tables, ≤ 64 keys, puts,
  deletes, range tombstones, unique timestamps, any commit order), folded into L0 SSTs in random
  chunks, then a random sequence of `plan` and `run` jobs at random horizons: for every key and
  every snapshot from the horizon to past the newest commit, reads over the `SstSet` equal a
  `BTreeMap` model of the full history; ≥ 1,000 cases.
- AC-103: Minimal output: a bottom compaction at a horizon above every commit leaves exactly one
  put per live key and no delete or range tombstone; above the horizon nothing is dropped.
- AC-104: Postgres oracle: seeded workloads of `INSERT`, `UPDATE`, `DELETE`, `TRUNCATE` and
  `DROP TABLE` over three databases of two tables run in Postgres 17, each table read after each
  transaction; the same writes, as versions at timestamp = transaction number, folded into L0,
  compacted L0 into L0 and then L0 into the run at a horizon mid-history: reads at every
  timestamp from the horizon on equal Postgres's rows; a table dropped at timestamp d is a
  manifest drop, which hides its rows at every snapshot, so it is compared below d on the set
  before the drop is added and at and after d as empty; 3 seeds × 400 transactions
  (`scripts/compaction-oracle.sh` re-records the transcripts from Postgres 17 and checks them).
- AC-105: Cuts: outputs are cut only between databases while a database fits the target; an
  output closes at the first database boundary past `target_bytes`; a database larger than
  `max_bytes` is cut between keys, never between two versions of one key; every output is a
  valid SST of `Codec::Zstd` data blocks.
- AC-106: A revoked database is excluded: no output holds its rows, every input that held it
  stays in the set as an entry pinned to its id range, and its reads are unchanged once its key
  returns. A database under a whole-database drop is omitted without its key; versions under a
  table drop are omitted.
- AC-107: `SstSet::replace` refuses (`Error::Stale`, changing nothing) when any input is gone, keeps every SST added since the
  pick, and places outputs at the job's level and seq; `plan` takes L0 inputs only as a contiguous
  run of seq, oldest first, and calls a job bottom only when its inputs are every SST touching
  its range.
- AC-108 (its numbers and which files L0 merges with changed by [upkeep](../upkeep/SPEC.md), AC-480): `plan` picks L0 into the run when L0 bytes reach `l0_ratio` (10%) of the run bytes they
  overlap or L0 holds ≥ `l0_files_max` (20) files, else L0 into L0 when L0 holds ≥
  `l0_merge_files` (8) files, else nothing; with no run yet, L0 at `l0_merge_files` makes the
  run: table tests at each threshold and one below.
- AC-109: Bounded memory: a job holds at most one round of reads per input, at most
  `Options::window` × `Options::max_blocks` decoded blocks (≤ 4 MiB) per input, plus the
  writer's `held()`. A job's bound is that times its inputs: `plan` takes at most the oldest
  `l0_files_max` L0 files (OQ-58: one job's outputs count as one), and the run SSTs they overlap are read one after another in as few
  chains as their extents allow (OQ-54), so a job over a disjoint run holds at most
  `l0_files_max` + 1 inputs' blocks. Asserted by the job's peak held-block bytes against the per-input bound, by a
  job over a long run, and by a planner test of an L0 backlog.
- AC-110: Requests: each input block is read once (a counting `RangeRead`), no LIST, and each
  output is one object.
- AC-111: Determinism: the same job, inputs, options and output ids give identical content
  digests of every output (OQ-21).
- AC-112: `scripts/model-check.sh`: `Compaction.tla` passes, and each of its six rules turned off
  violates `SnapshotStable`.
- AC-113: `cargo mutants` over `pscale-fold` and the zstd decode: every mutant is caught or listed
  in VERIFIED.md as equivalent with its reason.
- AC-114: `pscale-fold` holds the 95% line floor in the gate.
- AC-115: Benchmarks with allocation counts: `codec/zstd_decode_32k` (static context) within 10%
  of the heap context; `compact/merge` (8 L0 SSTs over a run, 200 B rows) and `compact/gc`
  (versions per second through the GC filter); `compact/gc`'s input rows per second per core ≥
  Postgres 17's `VACUUM FULL` of the same rows with half of them dead, the table with its
  primary key (OQ-54; ≥ 1×, goal 2×; the number without the index and `compact/merge`'s
  ratio recorded too), with a profile of the job in the PR.
- AC-116: Zone-map skips by timestamps: with the newer versions in an L0 SST of
  lower seq than the older ones, predicate scans equal the model at every snapshot (seen red
  with skips decided by seq); `has_older_overlap` equals a brute force over timestamps and the
  fold's closed timestamp, and reports every SST that really holds an older version.
- AC-117: Kept decoders on cache misses: zstd misses through `pscale-cache` decode on a context
  set up once in a managed workspace the cache keeps between them (at most `KEPT_MAX`, handed
  back as set up only to the decoder kind that set it up, and only to a decode of the database
  that last used it, else zeroed and set up again); `Cache::revoke(db)` drops and zeroes
  the idle ones last used for `db`, and one in use when it came is dropped, not kept, when its
  decode ends (seen red with the sweep removed); a dropped cache gives its pool up. `read/get_cold_zstd` (a point read whose zstd
  data block misses every time) measured before and after, with a profile.

## Test plan

Written first and seen failing: AC-100 against the heap context (it allocates); AC-102 with each
GC rule removed in turn (a version dropped below the horizon, a delete dropped above the bottom,
bottom computed from older SSTs only, the job's inputs taken from a stale set), the same rules
`Compaction.tla` turns off; AC-104's oracle is Postgres itself, independent of the code; AC-105
on a database larger than `max_bytes`; AC-106 with a keyring that revokes one database between
the pick and the run; AC-107 with a fold and a second compaction between pick and replace;
AC-110 with a counting `RangeRead`; AC-111 by two runs. Mutation testing (AC-113) checks that
these tests fail when the code is wrong.

## Request budget

Per job: one ranged read per coalesced run of input blocks (rounds of `window` reads per input,
each ≤ 4 MiB), each block once; section and partition reads as a scan's; one PUT per output
(`put_if_absent`, the caller's) and one manifest CAS. No LIST. Requests scale with the bytes
compacted, never with databases, keys or time per database (OQ-34's prefix-cut pooled
compaction). Reads: unchanged.

## Performance budget

Hot paths: the zstd decode (per block), the k-way merge and the GC filter (per version), the
writer (per entry, PR 22's path). `codec/zstd_decode_32k`: the static context ≤ 1.1× the heap
context's time. `compact/gc` (the job `VACUUM FULL` is compared with: same rows, half dead): input rows per core ≥ 1× Postgres 17's `VACUUM FULL` rows per
second on the same machine, goal 2×; 0 allocations per version in the merge and filter once
buffers have grown. Postgres ratios recorded when Postgres 17 runs on the same machine.

## Risks

A wrong GC rule silently loses or resurrects a row at an old snapshot: AC-102's model and
AC-104's Postgres oracle, the TLA+ model's six rules, and mutation testing. The horizon's
contract (≤ the GC horizon and every commit at or below it folded, commits refused at or below
it) is the caller's: `run` takes it as given, and the fold track must hold it. Workspace zeroing
adds ~94 KiB of `memset` per zstd miss: measured in AC-115.

## Tasks

M2.100 this spec, OQ-54 and the TLA+ model (AC-112). M2.101 zstd in managed scratch (AC-100,
AC-101, the zstd half of AC-115). M2.102 `pscale-fold` compaction, `SstSet::replace`, the
block cursor (AC-102 to AC-111, AC-114). M2.104 the zone-map
skip by timestamps (OQ-54, AC-116), its own change. M2.103 the Postgres oracle, benchmarks, profile and
mutation testing (AC-104, AC-113, AC-115). M2.105 kept zstd decoders on cache misses
(AC-117).
