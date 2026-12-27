# M11 part: one part of the cache for all blocks

Part of [M11](../SPEC.md); owns AC-640..659.

## Serves

FR-O5, NFR-L7, NFR-C1, OQ-45 (the block cache), OQ-95 (memory goes where it saves most) and OQ-111 (why that needs no moving).

## Delta

Against the [design](../../../design/auto-tuning.md) §4.2, which moves memory between blocks and what finds them (index and filter partitions, database sections):

- **They share all of the RAM tier.** S3-FIFO keeps what is read again, and a partition is read for each of the many blocks it finds. So memory is where it saves most from one read to the next, and nothing has to be measured or moved.
- **A fifth of `--cache-memory` comes back to use.** It was kept for `CacheClass::Meta`, which no reader asked for: all of them read partitions as data blocks. The class, its pool and `CacheSettings::ram_meta_bytes` are gone; `ram_data_bytes` is `ram_bytes`.
- **Not in it: open search indexes.** Their memory is an arena of its own, locked at the start, and it can't shrink yet. Queries and recent rows stay fixed, as designed.

## Acceptance criteria

- AC-640: The RAM tier holds as much as `--cache-memory` says, for any mix of blocks and partitions, and no more.
- AC-641: Partitions that many reads ask for stay while blocks below them come and go, whether they are a fifth of the cache or four fifths of it: 1 read of them in 100 misses at most.
- AC-642: Reads of tables whose partitions take 2 to 150% of the cache miss less often than before, and no more often than with two parts between which memory moves, once these have settled, beyond a twentieth.
- AC-643: A hit costs no more than before, beyond the noise.

## Test plan

AC-640 and AC-641 by unit tests of `pscale-cache` and `pscale-node`. AC-642 by a simulation over the RAM tier's own code, before and after. AC-643 by `benches/cache.rs`.

## Request budget

None added. Fewer GETs, as more fits.

## Performance budget

Hot path: a hit in RAM, unchanged. An eviction has one queue less to look at.

## Risks

- *A scan of much data drives the partitions out:* its blocks are read once and leave through the small queue, which has a tenth of the bytes.
- *A cache of an older node holds entries of the class that is gone on its disk:* none was ever written.

## Tasks

M11.3.
