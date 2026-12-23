# pscale-cache

The node's block cache (architecture §4.1, layer 1): RAM, then NVMe, then one GET through
`pscale-blob`. Design: [cache and blob](../../docs/design/cache-and-blob.md) §4 and §5; decisions OQ-45, OQ-48 and OQ-49.

| Module | Holds |
|---|---|
| `cache` | `Cache` and `CachedObject`: the read path, singleflight, admission, `read_suffix`, `read_ranges`, decoded reads, warming, `revoke`; `past_ram`: ranges a caller keeps itself, which leave no copy in RAM |
| `pages` | managed pages: the locked, non-dumpable arena decoded blocks live in, `PageSink`, revocation generations and pinned-page counts |
| `pages::span` | spans: contiguous memory under the same rules for a file that a reader takes as one slice (search segments), charged to `span_bytes`, asked for through a revocable `Grant` |
| `ram` | S3-FIFO by bytes for data, a CLOCK pool for metadata, scans kept out; sharded locks |
| `nvme` | the region log: append through a write buffer, seal with index and trailer, recover from trailers, reclaim the oldest region whole |
| `nvme::format` | the bytes of entries, indexes and trailers, each CRC32C-checked |
| `device` | `BlockDevice`, the file device (buffered or `O_DIRECT`) and the simulator's `MemDevice` with bit flips and failing writes |
| `key` | `BlockKey` (object, offset, length) and its stable hash; `CacheClass` |

Keys are exactly the ranges readers ask for, so coalescing stays with the SST reader, and an
entry never needs invalidation: objects are immutable.
