# M10 part: search files read a page at a time

Part of [M10](../SPEC.md); owns AC-30..49. Design: [search](../../../design/search.md) §2 and §5 (row 6b). Before it:
[storage](../storage/SPEC.md).

## Serves

FR-I4, FR-I6, FR-I7, NFR-L7, NFR-X2, NFR-X3, NFR-C1, OQ-31, OQ-48, OQ-63, OQ-72.

## Delta

An open index costs the memory of what every call needs plus what its searches use, and a cold search reads what it needs.
The *storage* part reads each segment whole; that stays, for small segments and where the kernel has no `userfaultfd`.
- **Only searches meet a page that is not there.** What commits, seals, snapshots and opens read stays in memory while the index is open: the *head*. It
  holds each row's key and begin timestamp, the versions, the small files, the norms, the terms index and the vectors' centroids. *Pages* are the rest: term dictionaries, postings, positions, vectors, the user's columns. The head is whole files, then copies of
  those pages of the others that opening them reads: both ends of each. It lies first in the segment's region, and the `IndexSet` has its
  length. All that a reader opens lazily and keeps is opened with the index. Lucene's read-ahead advice is off for paged files.
- **`lucene-mvcc` finds a key in a sorted file of its own,** `mvcc.keys`, in place of a postings field, which a second format for postings would have
  every open copy to the heap. Its columns of keys and begin timestamps get files of their own.
- **A merge reads its sources whole,** into memory it has reserved, as it writes its result. So nothing wrong it could read from a page is ever written.
- **The pager is a crate of its own,** `pscale-pager`, which knows of no pack or key. A database has a *group*: a budget, and mappings of the pages of its segments, locked, kept out of core dumps, which can be closed. One thread for the
  process takes the kernel's messages of faults and starts the fetch; it never waits for one. Installing the page lets the thread that met it go on. No signal handler is needed.
- **lucene-rust, additive:** `lucene-store` asks a pager that a program registers about addresses its own does not know: to fetch ranges, and whether they are there. Without one it costs a load.
  `lucene-mvcc` can merge from other directories than those it searches, and gets `reopen`: a segment is read from
  another directory from then on. It holds the merge's lock and the writer's, and the new reader shares the old one's versions, so an end set
  meanwhile is lost to neither.
- **A failed read ends the search.** Within one time limit for the whole search, a page that cannot be had is answered with zeros, on whichever thread. The failure is noted before that, for
  its segment, and cleared after the zeros are gone. A search begins by taking out zeros that have served their time, and clears their failure. It fails with the read's error if its segments still had a failure then, or got one since.
  Nothing decoded in a search outlives it.
- **Reads are announced together,** over all segments at once. Text: the dictionary blocks, then the postings and positions, as far as the term's
  counts say they go, up to 1 MiB a list, and read ahead from there. Vectors, in clusters: the lists of all segments are scanned, then all are reranked. A graph is a chain of
  reads, so a segment that has one (an HNSW graph's file) is written without pages, and stays whole. The hits' keys are in the heads. A fault is the exception.
- **A page leaves by being moved out.** `mremap` with `MREMAP_DONTUNMAP` takes it from the mapping in one step, to a place reserved for that, then it is zeroed and freed. A
  reader finds the page or faults, never zeros. The kernel then forgets that the mapping was locked and still counts the page as locked, so the page is unlocked for the move, and locked again before another is installed; if that fails the group closes.
  Closing a group first marks its segments failed for good, waits for installs under way and refuses new ones, then takes out every page. Who faults after it gets zeros.
- **One source of pages:** the blocks of 64 KiB of the pack, through `pscale-cache` (NVMe, then the store), checked and decrypted into locked memory
  as a whole read's are. A page is one block, held in the group and not in the cache's RAM. Fetches run on the node's runtime. Who waits for one is never one of
  its threads: searches run on threads that may block. A panic in a fetch is a failed read.
- **What an instance wrote** is put on NVMe as its pack is sent. Once the edit is in the set, the instance opens the segment by pages in place of the whole one, whose memory goes with the last search on it.
- **Heap copies of decoded postings** are freed when a search ends, not zeroed, as security §3.5 allows for the memtable's readers; this part's search threads
  hold them for one search at most.
- **Setting** `pscale.search_whole_max`: segments up to this size are read whole.
- Not here: calls from the commit path (*Commits* part); SQL; writing a segment larger than memory.

## Acceptance criteria

- AC-30: the oracle of AC-10 and AC-11, with segments paged and a budget of a tenth of their pages, over at least 1,000 seeds: the same bounds hold.
  Instances with whole and with paged segments of one set give the same answers.
- AC-31: an open reads the head of each segment, once, in GETs of at most 8 MiB, all in one round, and nothing when they are on NVMe. Over rows of 50 words and a vector of 128 dimensions
  the heads are at most 4% of the segments. A budget too small for the heads refuses the open.
- AC-32: a cold search over 10 segments of 50,000 rows, with rows in the buffer too, makes at most two rounds for a term, two terms, a phrase
  and a vector without a filter, its hits' keys included. The number of rounds with filters is measured and written down. Pages that faulted without being announced are at most 1 in 20 of those read.
- AC-33: commits, seals, snapshots, opens and attaches read no page: they run with a source that fails every read. This includes 10,000 updates of rows in sealed segments.
- AC-34: when a page cannot be read, a search ends with the read's error within 1 s of its time limit (beside newer searches of the segment, of theirs), however many pages it lacks, on `rayon`'s threads too, and never returns rows. A search that began
  before the failure cleared fails as well. Once the store is back, every search, at old snapshots too, is right.
  Each page of a small index is failed in turn. A source that panics is the same as one that fails.
- AC-35: a damaged block fails the searches that overlap a read of its segment, and nothing else: no other segment's, no commit.
- AC-36: a revoke with searches, merges and fetches under way leaves no page of that database, and no buffer a block was fetched or decrypted into, unzeroed once they have ended. A
  block fetched before the revoke is not installed after it. While mapped, pages are locked and left out of core dumps, which `/proc/self/smaps` shows, also after evictions with installs beside them.
- AC-37: heads, the group's budget and the pages that may be under way are reserved for the database when the index opens, and it stays within them. A search that
  floods one database evicts no page of another. A budget can shrink while searches run.
- AC-38: eviction beside searches never shows them a page of zeros: searches on 4 threads over a budget of 8 pages equal the model.
- AC-39: after a seal or a merge is in the set, its instance holds the head of the new segment and pages, not the whole; it makes no GET while the
  blocks are on NVMe. Commits, a merge, and searches at old snapshots under way meanwhile end right: no row that was deleted comes back.
- AC-40: an index without searches makes no request and, once the last search's time limit is over, wakes no thread, also after a failed read.
- AC-41: a fault served from NVMe costs at most 50 µs beyond the device's read and the decryption; warm searches take at most 1.05 times as long as over whole
  segments.
- AC-42: opensearch-serverless's tests pass on the changed lucene-rust, and the benchmarks of its own pager count at most 1% more instructions.
- AC-43: without `userfaultfd` an index opens whole, or is refused by its budget, and with it on a runtime of one thread nothing waits for ever.
- AC-44: mutation testing over what is new: every survivor is killed or explained in `VERIFIED.md`.

## Test plan

| AC | Test first | Wrong behaviour it catches |
|---|---|---|
| 30, 35, 38 | the storage part's oracle with paged segments | a wrong page served; a page dropped while it is read |
| 31, 32, 33, 39, 40 | counts and rounds from the blob meter; a source that fails | a chain of reads; a commit that waits for one |
| 34 | the store failing at each page of each call, in turn | zeros taken for data; a search that never ends |
| 36 | a revoke at each step of a fetch; `smaps`; a scan of the mapping | plaintext after a revoke |
| 37 | two databases, counters of the groups | one database emptying another's pages |
| 41, 42 | `benches/`, callgrind; the other repository's suite | a slower search for others who use the pager |

## Request budget

| Operation | PUT | GET | Rounds |
|---|---|---|---|
| Open, cold | 0 | the head of each segment, 8 MiB each at most | 1 |
| Search, cold | 0 | the blocks it needs, neighbours joined | 2 |
| Commit, snapshot | 0 | 0 | 0 |
| Seal | 1 | 0 | 1 |
| Merge | 1 | its sources' blocks not on NVMe, 8 MiB each | 2 |
| Idle | 0 | 0 | 0 |

LIST is never used.

## Performance budget

- Hot: a load from a page that is there: no code of ours (AC-41). A fault: one block read, decrypted and copied once.
- Warm searches announce too: finding that all pages are there may take at most 1% of a search.

## Risks

- *A search blocks its thread while it reads.* The SQL part has to run searches where that is allowed; the count of such threads bounds the reads.
- *Zeros can lead a decoder astray* before the check ends the call: it may panic, which stays in the call, but it must not loop or ask for
  memory without bound, nor use an index unchecked because it checked the same bytes before. AC-34's test goes over every page for that, and M10.9 over
  lucene-rust's unchecked accesses to files.
- *Heads grow with rows,* by about 20 bytes a row in a first measurement. For short rows without vectors that is a large part of the index.
- *A merge holds its sources and its result,* so memory bounds a merged segment sooner than in the storage part, where the sources were open anyway.
- *The kernel's part cannot be simulated.* The oracle runs with real faults, so its runs do not repeat exactly.
- *`userfaultfd` may be closed to a process* in a container; the whole mode is the way out.

## Tasks

- M10.7: this spec.
- M10.8: the pager: groups, faults, eviction, failures and closing, and lucene-rust's calls to it (AC-34, AC-36 to AC-38, AC-42).
- M10.9: lucene-rust: `mvcc.keys`, its columns in files of their own, `reopen`, announcements over all segments, merges from other directories (AC-32, AC-33, AC-39).
- M10.10: heads in the pack, the source of pages, paged `PackDirectory` (AC-31, AC-35, AC-36, AC-43).
- M10.11: `SearchIndex` over paged segments, whose calls that read heads end with a check that these were not closed; heads and pages
  count towards what the node may lock (`span_bytes`) and the database's budget; the oracle (AC-30, AC-34, AC-38 to AC-40).
- M10.12: measurements, mutation testing, `VERIFIED.md` (AC-41, AC-44).
