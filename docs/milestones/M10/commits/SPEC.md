# M10 part: search indexes behind commits

Part of [M10](../SPEC.md); owns AC-50..79. Design: [search](../../../design/search.md) §2 and §3. The parts before it built an
index that is handed commits, windows and a set by its tests. Here the store hands them over.

## Serves

FR-I4, FR-I6 and FR-I7 (their freshness and durability), NFR-L7, NFR-C1, NFR-X2, OQ-38, OQ-48, OQ-58, OQ-63, OQ-72, OQ-78.

## Delta

Decision OQ-78 has the choices and their reasons.
- **A tap on memory** (`pscale-bucket`). `Parts` gives a tap on a range of keys: first the versions its parts hold
  after a freeze, part by part, then each commit as it is applied, with the freezes between them. Memory
  refuses a tap from before the last part it let go, and one while the node lacks commits it skipped for want of a key; skipping one ends the taps there are.
  A tap has a limit in bytes: past it, it ends and says so. A bucket without taps pays one test per commit.
- **The manifest carries the set** (`pscale-bucket`, `pscale-fold`): the bytes of an `IndexSet`, which these crates do not read, and beside them
  the packs it names and those to delete. A manifest without them is written as before, byte for byte. A claim covers as many packs as SSTs, a freeze's one,
  if the manifest that settles it has a set: the log need not know. A view that is held keeps its manifest's packs as it does its SSTs.
- **A fold brings the seals** (`pscale-fold`). Through a trait, `Indexes`, the folder asks for the pack of the frozen part it folds, and puts that
  pack before its manifest edit, which takes the file of the rows and the seals. Pack and seals are
  kept until that is done: a retry sends the same bytes under the same name. If there is no pack, for whatever reason, the fold goes on and
  the indexes with commits in the part are behind; one without gets an empty seal, open or not. The set's position is the manifest's freeze after every such fold; one where it is not went without a fold, and all its indexes lack commits.
  A store that takes the file and three times refuses the pack ends in the same place.
- **A service** (`pscale-search`) implements `Indexes`. It opens an index when a search or a fold needs it, from the set and a tap, and closes it
  after a while without use. Whoever uses it next applies what its tap holds, one at a time, and a search waits for whoever is at it;
  `Store::maintain` does so for one that nobody searches. It creates, builds, merges, rebuilds and drops indexes in turns between folds, each by an edit of the folder's.
  A merge, and each turn of a build, logs a `Compact` record for its pack first. A build's packs are in the set as they are written, apart from its segments until the build is complete.
- **A build's snapshot is in the log** before a manifest names it, as the floor of an install record, so no later leader commits at or below it. A build that another leader began is begun anew.
- **A search waits as a scan does** (`pscale-txn`, `pscale-store`): one engine call notes the read of the index's keys for SSI and waits for commits
  on their way there at or below the snapshot. What the tap holds then is all the search has to apply.
- **Only the leader has open indexes.** A new leader opens them from the set and its own memory.
- Not here: DDL, the catalog, types, operators and the planner (the *SQL* part): definitions come from a trait, which the tests implement.
  A transaction's own uncommitted rows, also there. Zone replicas, splits and moves of a bucket, copies on volumes: none exists yet. Catching up from a fold's SSTs: OQ-78.

## Acceptance criteria

- AC-50: over random commits, freezes, folds, skipped commits and drops of memory, a tap taken at any moment is refused or gives every version of its range after its freeze exactly once and none
  outside it, each part's before that part's freeze, and a key's in the order of their timestamps.
- AC-51: a tap past its limit ends, frees what it held and says so; commits go on. Taking a tap holds the store's lock for at most 1,024 versions or 1 MiB at a time, and whoever empties one holds up no commit.
- AC-52: a manifest without indexes encodes to the bytes it did (golden). One with a set and packs reads back equal; each cut or changed byte is refused.
- AC-53: a fold with sealed indexes, all open, makes one PUT more than one without, whatever their number, and no other request but the DELETE that a claim costs if its pack was not written. A bucket without indexes, one whose
  indexes had no commit in the part, and an idle one make none more.
- AC-54: with a leader stopped, deposed or refused by the store before and after each request of a fold, a merge, a build and a drop: the manifest never names a pack that is not there or has other bytes than its editor wrote,
  and once the claims are settled and the wait is over, no pack is left that it does not name.
- AC-55: a seal that fails, panics or runs out of memory leaves the fold as it would be without the index: same file, same install record. The index is behind,
  searches are refused with a reason, and it is rebuilt without anyone asking, each failed try twice as long after the last.
- AC-56: a search that begins after a commit was acknowledged sees it, on the node that has the index open or not, also right after a restart and a change of
  leader. It never sees one above its snapshot, or half of one.
- AC-57: the oracle: at least 1,000 seeds of transactions (rollbacks, savepoints, and ones prepared over two groups), folds, merges, builds under way while rows change, drops, restarts, leader changes on
  three nodes, a store that fails, and a key revoked and granted again. Every search equals a scan of the same transaction: the rows with a word are equal, the neighbours are visible
  rows with exact distances. At most 20% of searches are refused, and at the end every index answers.
- AC-58: each planted fault is found by AC-50's to AC-57's tests: a commit that skips the tap, a freeze marked before the commits it covers, a set edited before the pack is there,
  a build that starts from a snapshot with a commit still on its way below it, a search that does not wait for commits or for another that applies them, an index used on after its tap ended,
  a tap from before the last part let go, a build on a node that skipped a commit, a build's snapshot that the log lacks, and a claim settled without a look at the packs named.
- AC-59: under SERIALIZABLE, write skew through a search is refused as through a scan of the table.
- AC-60: a commit to a table without an index costs at most 1% more instructions than before. One to a table with an index costs at most 15% more, for the copy of its rows: no wait,
  no analysis, no request. One to a table without, in a bucket with 1,000 indexes on other tables, costs at most 5% more. Measured with callgrind on `benches/engine.rs`.
- AC-61: applying keeps up: over 200,000 rows of 50 words, commits with an index and the work that indexes them take together at most as much CPU as Postgres 17 takes for the same rows with a GIN index; the goal is half.
- AC-62: opening an index of 200,000 rows whose segments are on NVMe, with 64 MiB of commits in memory, takes less CPU than those commits took to index live.
- AC-63: mutation testing over the new code: every survivor is killed or explained in `VERIFIED.md`.

## Test plan

| AC | Test first | Wrong behaviour it catches |
|---|---|---|
| 50, 51 | a property test against a list of all commits | a lost, doubled or misplaced version |
| 52 | golden bytes, property tests | old manifests unreadable |
| 53, 54, 55 | `pscale-fold`'s stopped leaders with a stand-in for `Indexes`; the blob meter | an index that holds a fold up; packs nobody deletes |
| 56, 57, 58, 59 | the store in the simulator, planted faults first | a search that differs from the rows |
| 60, 61, 62 | `benches/`, callgrind, Postgres 17 on the same machine | a tax on every commit |

## Request budget

| Operation | PUT | GET | Rounds |
|---|---|---|---|
| Fold, with commits to indexed tables | 1 more | 0; an index not open: its heads, if not on NVMe | 1 more |
| Merge | 1 and a manifest write | sources not on NVMe | 2 |
| Create, drop | a manifest write | 0 | 1 |
| Build | 1 and a manifest write for each turn, of at most 256 MiB of rows (a setting) | the rows' blocks | per turn |
| Commit, search of an open index, idle | 0 | as the paged part says | |

A pack is deleted once, with the SSTs. LIST is never used.

## Performance budget

- Hot: applying a commit (AC-60), and indexing it later (AC-61), against Postgres 17.
- A warm search is the paged part's, plus one engine call and a look at an empty tap.

## Risks

- *Leader changes are slow with large memory:* the first search after one indexes up to `storage.fold_bytes`. AC-62 measures it: about 14 µs of CPU for a row of 50 words, 2.8 s for 64 MiB. Followers with open
  indexes are the remedy, once zone replicas exist.
- *A rebuild reads the whole table* where a fold's file would do. How often seals fail decides (OQ-78).
- *A build of more than about 8 GB of rows in one bucket fails:* an index has at most 64 segments, and each turn writes one of at most 256 MiB of rows, or what a quarter of the
  database's memory for indexes holds (`memory` less the pages: some 120 to 200 MiB as it is set by default). A bucket is meant to split at
  256 MiB (OQ-11), a thirtieth of that; one that has not cannot be indexed, and is scanned. Merging a build's segments as it goes would not
  lift it: a merge holds about 7 times its bytes, so by default it makes segments of some 100 MiB, no larger than what a turn writes.
- *Commits that wait for an open index are outside its database's memory budget,* up to 64 MiB each (a setting). They are applied each second, so little waits unless applying is slow.
- *A fold opens a closed index* to seal what was committed to it, and closes it after: a bucket with many small indexes that nobody searches pays for that in reads from NVMe.
- *A long merge or turn of a build holds up the bucket's folds,* as a compaction does. Both are bounded by bytes.
- *The manifest grows by up to 4 MiB.* It is written at each fold; a bucket with many small indexes pays for them there.

## Tasks

- M10.13: this spec, decision OQ-78.
- M10.14: the tap, and the engine's call for a search (AC-50, AC-51, AC-59, AC-60).
- M10.15: the manifest and the fold (AC-52 to AC-55).
- M10.16: the service: open, apply, seal, search, close, create, build, merge, rebuild, drop (AC-55, AC-56).
- M10.17: the oracle over the store and the planted faults (AC-57, AC-58).
- M10.18: measurements, mutation testing, `VERIFIED.md` (AC-61 to AC-63).
