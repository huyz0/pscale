# M2 part: upkeep without being asked

Part of [M2](../SPEC.md); owns AC-470..489.

## Serves

FR-O4 (no `VACUUM` to run), NFR-O11 (dead rows' bytes go within 7 days), NFR-E1 (an idle database makes no request), OQ-95 (the
decision), OQ-54 (what a merge may drop), OQ-34 (a byte written ten times at most), NFR-O9.

## Delta

`compact::plan` starts a merge for the bytes and the number of new files only. Rows deleted from a bucket that nobody writes to
any more stayed in the store for good, and so did what an open snapshot had kept out of the last merge.

- `pscale-sst`: a directory row counts the database's entries, those a merge may drop, and the keys whose oldest entry is a
  delete ([format v5](../../../design/sst-format.md) §7). The row's small numbers become varints, so it gets shorter.
- `pscale-fold`: files merged into L0 count as no younger than their inputs, so that what they hide keeps its age. `compact::dead` works out from the manifest alone when the dead rows are to start a merge
  ([auto-tuning](../../../design/auto-tuning.md) §3.2). The merge takes all files of the bucket. `maintain` returns that time as the next
  one to be called at, as it does for deletes.
- Settings: `storage.dead_within` (6 days) and the prices.

- `compact::plan`: new files merged with all others in L0 whenever there were eight, so that the largest was written again and again. Now five
  that are alike in size make one, and L0 goes into the run at 18% of its bytes instead of 10%. Three settings of a cell, `Policy`; `l0_alike_pct` at its most, 8 files and
  10% are the old rule.

- `pscale-store`: several threads may work on files at once, each at another bucket, and the bucket that needs it most comes first. A commit to a bucket whose merges are late waits.
- `pscale-node`: says on standard error when it slows commits down.

Not changed: what a merge may drop (OQ-54, `Compaction.tla`, where a merge takes any files) and the order of steps (`Flush.tla`):
one bucket's folds and merges still follow each other.
Not covered: rows of dropped tables ([dropped](../dropped/SPEC.md) does them), rows that PITR will keep (M7), dead rows that are in the way
of reads (OQ-95's other two reasons, M11), and a bucket whose log says nothing of it any more when a new leader starts: it is
looked at when next used (OQ-58).

## Acceptance criteria

- AC-470: The counts of a directory row equal their definition for any entries, as the writer returns them and as a reader finds them. A
  row of a database of 64 MiB takes at most 48 bytes, as before.
- AC-471: The merge that drops deleted rows starts `dead_within` after them at the latest, with no other write and however large or few they are; its inputs
  are deleted `retire_after` later. The bucket makes no request before it, and none after its inputs are deleted.
- AC-472: Rows an open snapshot may read stay, and waiting for it makes no request. They go within minutes after it ends, once their
  time has come, whether they are in new files or in the run.
- AC-473: A new leader that has read the manifest comes to the same time.
- AC-474: A database whose key is revoked starts at most one merge, not one after another: not after merges of other files, nor under a new leader.
- AC-475: Dead rows are due when keeping them has cost what the merge does, by the prices set.
- AC-476: Rows that updates made smaller go in time as well. Files that can't hide anything are never due.
- AC-477: After a merge for dead rows at any horizon nothing is due at that horizon, and every snapshot from it on reads as before.
- AC-478: Through the store, rows deleted by the last writer leave the object store, also after a restart.
- AC-479: Folds and merges cost no more than before, beyond the noise, and the question when dead rows are due less than 5 ms for a bucket of 1,024 databases, once for each manifest.
  Every planted fault in `compact/dead.rs`, in the counts and in the folder's use of them fails a test, or has its reason.

- AC-480: L0's files merge once `l0_merge_files` side by side are alike: each at most `l0_alike_pct` of the average of the newer ones. A larger one is left out, a newer small one is
  no obstacle, and what is merged keeps its place by age.
- AC-481: More files than one job takes always start one, whatever their sizes.
- AC-482: Over a run of 256 MiB that is updated evenly, folds from 256 KiB to 32 MiB are written at most ten times (OQ-34), and L0 stays under 20 files (NFR-O9). Files
  written for real agree.
- AC-483: Point reads take at most 1.1 times as long as under the old rule, on average over the same folds.

- AC-484: `Store::maintain` may run on several threads side by side, each at another bucket. A bucket that takes long holds no other up, and a thread that gives up halfway leaves its bucket
  to others.
- AC-485: First comes the bucket whose fold frees the most memory, then the one with the most new files. Each has one turn a round.
- AC-486: Once a bucket still has `l0_files_max` new files after its turn, its commits wait 100 ms, and as much longer for each more, a second at most. From half more on they fail with `53400`.
  Reads, commits elsewhere and commits to a bucket whose merges keep up wait for nothing. Not late are files that no merge can make fewer, as they hold a revoked database, and what an
  earlier leadership of the node left.
- AC-487: While commits wait for a merge that failed, it is tried again at least once a minute.
- AC-488: Every planted fault in who is next, in the wait and in the count of late buckets fails a test, or has its reason.

## Test plan

AC-470 against a brute force over random entries, seen failing with counts of zero. AC-471 first, as a bucket with a real clock and a metered store: it
fails on main, where the bytes stay. AC-477 is the one that finds a merge that calls for the next: random commits, files, horizons and an
earlier merge. AC-478 catches a store that never calls `maintain` again.

## Request budget

One merge for each lot of dead rows: a GET per 4 MiB read and up to two per file, a PUT per 16 MiB written and one for the manifest, then the
deletes. Nothing at any other time, and no LIST. At the defaults a bucket that is written to pays this once in 6 days, and sooner
only where the bytes kept would cost more.

## Performance budget

The hot path it touches is the writer's `add`, once per entry: `flush/*` and `compact/*` no slower than before (AC-479). `VACUUM FULL`
is the measure of the merge itself (AC-115), unchanged.

## Risks

- *A merge that leaves its reason in place* would run again at once, for ever: AC-477, AC-474.
- *A wrong estimate.* A delete counts as an average row of its database. Too high, it brings a merge sooner than it pays; too low, the limit holds.
  A bucket that is only added to pays for a merge every 6 days that it didn't need. Each merge counts anew.
- *Many merges due together,* a week after a nightly job that deletes in all databases: one thread does the files of a node, a bucket at a time, so they
  hold up folds. M2.172 lets several threads do it.
- *A database of which one key version is revoked and another not:* `compact::run` decides from a job's inputs, so a merge of new files alone may take
  in rows that the next merge of all pins again. No keyring has versions yet; `run` must be told of the whole set before key rotation exists.
- *A key that is restored:* its database counts again from the bucket's next manifest on, not at once.
- *Counts in clear:* how many rows and deletes a database has in a file is readable with the bucket ([security](../../../design/security.md) §3.3).

- *Files that are never alike,* each a sixth of the one before: they go into the run at 20 files or 18%, as before.
- *Folds below 256 KiB:* 10.6 times with 128 KiB and 11.0 with 64 KiB, before 25.7 and 40.1, and reads take up to 1.14 times as long. A fold that small is one made by its age, in a bucket with few writes.
- *A commit that waits holds its row locks* for up to a second. It waits before its timestamp, so no reader waits with it.
- *A node's group has one bucket today,* so its one thread is enough, and what waits is every commit of the group, of all its databases. Folds of a bucket still wait for its own merge.
- *A spread transaction* is slowed by the part that decides it, not by its others.
- *The model's updates are even.* Rows added at the end, or updates of few rows, make the run merge less than this, never more.

## Tasks

M2.170 the counts, the rule and its use (AC-470 to AC-479). M2.171 merges of files alike in size (AC-480 to AC-483). M2.172 several threads for files, and commits that wait for merges that are late (AC-484 to AC-488).
