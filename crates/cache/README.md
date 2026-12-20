# pscale-cache

The node's block cache (architecture §4.1, layer 1): RAM, then NVMe, then one GET through
`pscale-blob`. Design: [cache and blob](../../docs/design/cache-and-blob.md) §4; decision OQ-45.

| Module | Holds |
|---|---|
| `cache` | `Cache` and `CachedObject`: the read path, singleflight, admission, `read_suffix`, `read_ranges`, warming |
| `ram` | S3-FIFO by bytes for data, a CLOCK pool for metadata, scans kept out; sharded locks |
| `nvme` | the region log: append through a write buffer, seal with index and trailer, recover from trailers, reclaim the oldest region whole |
| `nvme::format` | the bytes of entries, indexes and trailers, each CRC32C-checked |
| `device` | `BlockDevice`, the file device and the simulator's `MemDevice` with bit flips and failing writes |
| `key` | `BlockKey` (object, offset, length) and its stable hash; `CacheClass` |

Keys are exactly the ranges readers ask for, so coalescing stays with the SST reader, and an
entry never needs invalidation: objects are immutable.
