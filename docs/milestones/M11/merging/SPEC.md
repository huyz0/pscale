# M11 part: reads that waste no work on what is gone

Part of [M11](../SPEC.md); owns AC-600..619.

## Serves

NFR-O11 (dead rows cost no reader for long), FR-O4 (no `VACUUM` to run), NFR-O10, NFR-E1, OQ-95 (merges paid by what
reads waste) and OQ-110 (stretches without a row).

## Delta

Against the [design](../../../design/auto-tuning.md) §3.2, which has a merge as the only cure for dead rows in the way of reads:

- **Stretches (OQ-110), new.** A merge of a bucket costs some 12 core-seconds. By the rule that waste pays for it, a queue's
  readers would walk over 20,000 deleted rows before one is due, a millisecond for each look at the first row. So a scan that passed many
  deleted rows in a row notes where, and later ones go around it. That needs no merge, no request and no byte in a file, and it
  works as well for rows that a snapshot or the retention (NFR-D2) keeps in the files.
- `pscale-bucket`: `Gone` holds a bucket's stretches, 64 at most, and `Trail` finds them while a scan runs. `MergeScan` goes around one
  by stopping its cursor before it and moving that on: into a block it holds, or past blocks not asked for yet, with reads as large as they had grown.
- `pscale-txn`: the engine asks `Gone` at each chunk, notes what scans found, cuts a stretch where a commit puts a row, and forgets all with the leadership.
- Setting `storage.dead_rows_noted` (64; 0 is off).
- **Merges paid by reads (OQ-95).** `Waste`, one for each bucket and outliving its views, counts what reads did in vain, in nanoseconds of a core: each file looked in beyond the
  first (160), and each dead entry passed (40). Dead entries newer than the horizon count apart until a merge may drop them. Once the sum reaches what a merge costs, by OQ-95's prices, the merge is due: of the new files into one, or of all into the
  run. Without knowing the future, that is at most twice the least one could have paid.
- `pscale-fold`: `compact::reads::paid` picks the merge, after all other reasons had their turn; the store asks when the counter says so, with no timer. Setting `storage.merge_for_reads` (on).

Not changed: what a merge may drop, file formats, the log. Not covered: rows deleted here and there among live ones, which
stretches don't help and merges for waste do; one key with thousands of versions; `Txn::scan_many`, whose ranges are short.

## Acceptance criteria

- AC-600: Every scan gives the rows it gave before, at every snapshot, with own writes, whatever was noted: random histories over memory and files,
  with folds, merges, restarts and held snapshots, where each single dead row is noted.
- AC-601: What is noted has no live row for any snapshot from its timestamp on, though rows were committed since the scan's snapshot. Nothing is noted where a
  transaction wrote itself, below what the files hold, or where this node skipped a commit.
- AC-602: A row that a commit puts in a stretch is found by the next scan, and the rest of the stretch is still gone around.
- AC-603: A bucket keeps 64 stretches at most, those that save most; two that touch are one.
- AC-604: With 512,000 of 600,000 rows deleted from a queue's front, by single takes and by one statement, finding the first row takes at most 1.5 times as long as in the
  fresh table, from the second look on, in memory and in files. Taking a row costs no more than in Postgres 17 with autovacuum.
- AC-605: Going around dead rows in files makes no request for the blocks they lie in, beyond the round that reaches them, and none at all where the scan begins there. Going around many short stretches makes no more requests than walking through them.
- AC-606: Scans, lookups and commits without deleted rows take no longer than before, beyond the noise, and allocate nothing more.
- AC-607: Every planted fault in `gone.rs` of both crates and in their use fails a test, or has its reason.
- AC-608: New files that lookups or scans look in side by side become one once that work reached the merge's cost, and not before.
- AC-609: Deleted rows among live ones go once scans paid for it. Those that a snapshot or the retention needs count for nothing until it ends.
- AC-610: A store that is only read merges too, also after a restart, by the counter alone: no timer, no request before the merge is due. With the setting off it never does.
- AC-611: Files that nobody reads, and reads that find all in one file, start no merge.
- AC-612: Counting costs lookups and scans nothing beyond the noise.

## Test plan

AC-600 is the store's history test with the setting at 1, 3 and 64, and the scan proptest of `pscale-bucket`, run twice over the same data, the second time around what
the first noted: it found two stretches that began at a live row. A second one goes around stretches of its own choice, with rows in them. AC-601 and AC-602 in the engine, one case for each reason. AC-604 by `scripts/queue-vs-pg.sh`. AC-605 with a cold cache, by the meter. AC-608, AC-609 and AC-611 in `pscale-fold` with small prices, AC-610 through the store.

## Request budget

Fewer GETs where dead rows lie in files. A merge that reads paid for: 2 GETs a file, one for each 4 MiB, a PUT for each 16 MiB and one for the manifest. Its cost is what readers wasted before, so requests grow with work done, not
with databases or time; an idle bucket makes none.

## Performance budget

Hot paths: the step of a scan (`Cursor::advance`, `MergeScan::advance`, memory's visit), which counts what it passes; the start of a chunk and the apply of a
put, which look whether the bucket has a stretch. Benches `view/*` and `store/*`, AC-606. Against Postgres: AC-604.

## Risks

- *A stretch that hides a row* is a wrong answer. It is a claim about the data from one timestamp on, which only a put ends; all puts go through two functions of `Data`. A new way for rows to reach a
  bucket must end stretches too.
- *Stretches cut to pieces,* where rows are put here and there among deleted ones: 64 at most, the smallest go first. A scan then walks as before. What
  follows a row that was put counts for an eighth of the stretch, as most rows come behind others.
- *Databases of one bucket share its 64 stretches:* one with many long ones pushes out those of others, who then walk as before. A scan notes 64 at most.
- *A stretch that grows takes the timestamp of what it grew by,* so snapshots older than that walk over the whole of it again.
- *Memory:* 64 times two keys of 8 KiB, 1 MiB a bucket at worst.
- *Chunks of one transaction read by several threads at once* would each look at its own writes; today a transaction has one, and its writes don't change while a chunk is taken.
- *The setting is the store's,* as `fold_bytes` is: a server has no flag for it. At 0 nothing is noted or gone around; the 3 to 5% of AC-606 remain.
- *The first look* after a large delete, or under a new leader, walks over all of it.
- *Noting takes the engine's lock,* once for 64 rows passed or more, and looks at 16,384 entries of memory at most, those in known stretches not counted. So a longer one grows with each scan.

## Tasks

M11.1 stretches (AC-600 to AC-607). M11.2 merges for what reads waste (AC-608 to AC-612).
