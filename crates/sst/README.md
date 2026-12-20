# pscale-sst

pscale's table file on S3: sorted, immutable SSTs read by HTTP range, never downloaded whole.
Design: [storage format](../../docs/design/storage-format.md). Bytes:
[SST format](../../docs/design/sst-format.md). Decision: OQ-43. Spec:
[M2 SST track](../../docs/milestones/M2/).

## What is here

| Module | Holds |
|---|---|
| `entry` | entries, their order (key ascending, timestamp descending), range tombstones, key ranges |
| `codec` | varints, CRC32C and the section envelope (`payload ‖ codec ‖ crc32c`, lz4 or zstd) |
| `block` | 32 KiB data blocks: prefix-compressed keys, restarts every 16 entries, seek and iterate |
| `ribbon` | the Ribbon filter (band 128, 7 bits, ~0.8% false positives, ~7.4 bits per key) |
| `zone` | zone maps on chosen columns and the predicates they rule out |
| `index` | index partitions: one fence, handle, timestamp range and zone set per block |
| `meta` | the top index (`SstMeta`), header and footer |
| `writer` | `SstWriter`: streams sorted entries to a sink, returns `SstMeta` |
| `read` | `RangeRead`, the only way bytes come in; `MemObject` and `Counting` for tests |
| `reader` | `open` from the object alone; `Sst::get`, three dependent reads at most |
| `scan` | scan planning: MVCC-safe block skips, coalesced reads, rounds of bounded width |
| `manifest` | `SstSet`: the bucket manifest's SSTs, drops and heat hints |
| `merge` | the reference merge of versions and tombstones at a snapshot |

## What is not here yet

Encryption (the envelope's payload gets an AEAD when `pscale-crypto` lands), out-of-line large
values, compaction and folds, and the adapter from `pscale-cache`'s object handle to
`RangeRead`.

## Benchmarks

`cargo bench -p pscale-sst`: `block/seek_32k`, `block/iter_32k`, `filter/ribbon_query`,
`write/sst_8mib`.
