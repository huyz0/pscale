# M10 part: index segments in the object store

Part of [M10](../SPEC.md); owns AC-1..29. Design: [search](../../../design/search.md) §2 and §5 (row 6b).

## Serves

FR-I4, FR-I6 and FR-I7 (their storage), NFR-L7, NFR-X2 and NFR-X3 (sealed bytes, revocation), NFR-C1,
OQ-38, OQ-48, OQ-63, OQ-64, OQ-72.

## Delta

A new crate, `pscale-search` (layer 6), over `lucene-mvcc`. It is a library that nothing calls yet:
its tests play the log and the manifest. Decision OQ-72 has the choices and their reasons.
- **Packs.** One object holds what one fold, or one merge, wrote for any number of indexes: each segment's
  files one after another, then the list of them. All of it is cut in blocks of 64 KiB, each sealed under its
  database's key by `pscale-sst`'s sections (a new `SectionKind`). A pack's id is a hash of the log record's 128
  random bits, the term and a number, as an SST's is, in a domain of its own. A retry sends the same
  bytes; whoever seals anew takes a new number.
- **`IndexSet`:** no Lucene type in it: for each index its state (building from `B`, ready, behind from a log
  position, invalid), key range (sealed), horizon and segments in order, each with its pack, key version and place.
  Edits are pure functions: attach a seal, attach a merge, complete a build, fall behind, catch up, split. A seal also carries the merge its instance searched
  when it was written, if the set may lack it, and both go in with one edit or neither. Positions of the log count on over a move to another
  group's, whose own may be lower. It encodes
  to bytes that the bucket's manifest will carry; here a CAS'd object, fenced by epoch and term, stands in for it.
- **`PackDirectory`:** a segment as a read-only Lucene directory. Its files are read whole before the open,
  in one round, checked and decrypted into locked, managed memory of `pscale-cache`. So a search, a commit, a seal and a
  merge read memory only: none can fail or wait on the store. Seals and merges write their files into the same kind
  of memory, since the index goes on searching what it wrote. `pscale-cache` gains contiguous locked
  memory for a file, and a read of its blocks from NVMe or the store that keeps no second copy in RAM.
- **Behind, and back.** An index falls behind from a log position when a commit could not be applied, a seal failed or
  was refused, or its key is revoked at a fold. It then refuses searches, and applies,
  freezes and seals nothing. To catch up it is dropped and reopened from the set's segments (as building, if it was), then takes
  every commit after the position they reach, in log order, with the log's freezes at their positions, before any new commit
  or search. The caller hands it those commits: the log's here, the fold's SSTs' in the commits part. A refusal on one
  instance is that instance's state only. The set says behind when a fold's edit lacks the index's seal, and ready again only in the edit
  that attaches seals reaching that fold's position. It can also be built anew.
- **`SearchIndex`:** one bucket's part of an index: apply, freeze, seal, merge, build, search, attach, reopen, each
  within memory reserved for its database. An index that does not fit does not open, and the caller scans.
- **lucene-rust,** additive: `lucene-mvcc` reports the bytes a build keeps.
- Not here: reading part of a file (the *paged reads* part), so an open index costs its size in RAM; calls from the
  commit path, folds, compaction or the manifest; deleting packs; replicas on other nodes (tests attach on
  several instances); copies on volumes (OQ-59); SQL.

## Acceptance criteria

- AC-1: random segments of 1 to 50 indexes over 1 to 5 databases read back byte for byte from one pack. A pack cut
  short or with any one byte changed fails, as damaged, the open of each segment that touches the
  change, and of no other.
- AC-2: a block moved to another offset, pack, database or key version is refused. No plaintext of a document, term or
  key is in a pack, on the cache's device or in an encoded `IndexSet`.
- AC-3: a fold that seals 1, 10 and 1,000 indexes makes one PUT; a merge makes one. No path LISTs.
  An index with nothing to seal adds nothing, and an empty fold makes no request.
- AC-4: opening an index reads each segment's range once, in GETs of at most 8 MiB, all in one round; one that is on NVMe
  makes none. Two callers opening it at once make each GET once.
- AC-5: once open, apply, seal, merge (its PUT aside), search and an idle hour make no GET. This includes 10,000 updates and
  deletes of rows in sealed segments, and replaying them.
- AC-6: an open that fails (the store down past its retries, a damaged block, a revoked key) returns that error, keeps no
  memory and leaves the index and other databases' as they were. After the store is back it succeeds.
- AC-7: `revoke` on an index refuses new searches and commits at once and ends its merge or seal without a PUT. When the last search, seal,
  merge or build under way has ended (its next write fails), no plaintext page of that database is left: each is zeroed before it is unmapped, and
  lucene-rust's heap copies are freed. This holds for files read, sealed and merged alike. A decrypt that began before the revoke keeps nothing. Granted again, the index opens
  and answers, after catching up if a fold passed. While mapped, the pages are locked and excluded from core dumps, which `/proc/self/smaps` shows.
- AC-8: `IndexSet` decodes to what was encoded for random sets. Every cut or changed byte is refused, by a MAC under the
  caller's key as the manifest's is, with no panic and no allocation beyond the input's order. A golden file holds the bytes.
- AC-9: a set of 1,000 indexes with 10 segments each encodes in at most 1 MiB. An index holds at most 64 segments: past them a
  seal is refused and the index falls behind, so a fold is never held up.
- AC-10: the oracle: at least 1,000 seeds of upserts, deletes, freezes, seals, merges, online builds, splits,
  a split during a build, restarts from the set plus the log, revocations and grants, on three
  instances of one log. Every search equals a scan of a model at the same snapshot: text sets
  equal, vectors visible and with exact distances, and the nearest ones exactly when every cluster is read.
  Every index answers again by the end of its run, and at most 20% of all searches are refused. The same holds
  with commits, seals, merges and searches on threads of their own, where no instance is lost or opened again and
  every set there was opens to the right rows.
- AC-11: in the same runs the store fails, loses answers and repeats writes, memory is refused at any reservation, instances crash between any
  two steps, and leaders are deposed after their pack is written and before, during and after the
  set's edit. The set never names a pack that is not there or has other bytes than its editor wrote, a deposed leader's edit
  never holds after its successor's, and it reopens from the set and answers as the others. A bucket that
  moves to a group whose terms are the same numbers makes no id twice. A crash between
  catching up in memory and the seal that covers it loses nothing.
- AC-12: an index behind, building or invalid refuses to search, with a reason the planner can use to scan; so
  does a snapshot below its horizon. A revoked database's index falls behind while its pack-mates seal.
- AC-13: memory is reserved for its database before it is used, by buffers, opens, seals, merges and builds, and refused with
  `53200` when it does not fit. A refused commit stands, so the index is behind from it. A build is abandoned when the changes it keeps pass its limit. While one database is at its
  limit another opens and searches, and while search files fill their share of the node (a setting) SSTs still decode. Peak heap of an open, a seal and a merge, measured by a counting allocator,
  stays within what was reserved, over text, columns and vectors.
- AC-14: each of eight planted faults is found by AC-10's or AC-11's runs: the set edited before the PUT is
  acknowledged, a merge placed after a newer seal, a split child without its key range, a horizon not
  recorded, a build completed without its kept changes, a resealed pack under the old id, a later commit
  applied while behind, a seal without the merge it was written over.
- AC-15: a panic in a search, seal or merge stays in that call. After a search or a merge the index is as it was, after
  a seal it is opened again.
- AC-16: `Cargo.lock` gains no crypto crate. `scripts/check-rust.py` refuses a manifest other than `pscale-search`'s
  that names a crate of lucene-rust, seen failing on a planted one.
- AC-17: writing a pack, from finished segment files to its bytes, runs at ≥ 1 GB/s on one core, and so does opening one that
  is on NVMe, the device's time aside.
- AC-18: warm searches (one term, two terms, a phrase, a vector) take at most 1.05 times as long as over the same
  files in lucene-rust's own memory directory.
- AC-19: the top 10 of one and of two terms over 200,000 rows, warm, on one core, take at most half as long as
  Postgres 17's `@@` with GIN and `ts_rank`, and the top 10 vectors at equal recall no longer than pgvector's
  HNSW, on the same machine. A build that cannot be had in the session is `NOT-RUN`, never estimated.
- AC-20: mutation testing over the crate: every survivor is killed or explained in `VERIFIED.md`.

## Test plan

| AC | Test first | Wrong behaviour it catches |
|---|---|---|
| 1, 2, 8, 9 | property tests and golden bytes | a torn or swapped block served as data; an unreadable old set |
| 3, 4, 5 | counts from the blob meter over `MemStore` in virtual time | a request per index, or per updated row |
| 6, 7, 15 | a fault at each read; a revoke between decrypt and use; `smaps` | an index open on half its files; plaintext after a revoke |
| 10, 11, 12, 14 | the oracle in the simulator, planted faults first | a lost or doubled version after a merge, a split or a leader change |
| 13 | counting allocator, budgets of a few MiB | one database taking the node down |
| 16 | `scripts/selftest-checks.py` | a second crypto module by way of a dependency |
| 17, 18, 19 | `benches/` and callgrind | a tax on every fold or warm search |

## Request budget

| Operation | PUT | GET | Rounds |
|---|---|---|---|
| Seal, for a whole fold | 1 | 0 | 1 |
| Merge | 1 | 0: its sources are open | 1 |
| Open | 0 | each segment's bytes not on NVMe, 8 MiB each | 1 |
| Apply, search, idle | 0 | 0 | 0 |

LIST is never used. The stand-in for the manifest is not counted: a fold writes its manifest anyway.

## Performance budget

- Hot: a warm search (AC-18, AC-19): a plain load from memory, none of our code.
- Per fold: writing the pack; per open: reading it (AC-17). Sealing a segment is lucene-rust's, measured there.

## Risks

- *An open index costs its size in RAM,* and a cold one downloads all of itself. Fine for tests and small indexes, not to
  ship: the SQL part needs the paged reads part first.
- *lucene-rust starts threads with `rayon`.* The simulator runs it in a pool of one thread.
- *Vectors are stored twice,* in the clusters and beside them: 82% of a segment in a first measurement. Not solved here.
- *Heap copies made by lucene-rust* are freed on a revoke, not zeroed. Security §3.5 allows this for a group's other plaintext
  only in the memtable's arena; the paged reads part decides whether decoded postings need one.
- *The set's shape may change when the manifest takes it.* Nothing stores it before then.

## Tasks

- M10.1: this spec, decision OQ-72.
- M10.2: lucene-rust: the size of a build's kept changes.
- M10.3: packs and `IndexSet` (AC-1 to AC-3, AC-8, AC-9, AC-16, the writing half of AC-17).
- M10.4: `PackDirectory`, its memory, revocation (AC-4, AC-6, AC-7, AC-17, AC-18).
- M10.5: `SearchIndex` and the oracle (AC-5, AC-10 to AC-15).
- M10.6: the comparison with Postgres 17, mutation testing, `VERIFIED.md` (AC-19, AC-20).
