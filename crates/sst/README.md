# pscale-sst

pscale's table file on S3: sorted, immutable SSTs read by HTTP range, never downloaded whole.
Design: [storage format](../../docs/design/storage-format.md). Bytes:
[SST format](../../docs/design/sst-format.md). Decision: OQ-43. Spec:
[M2 SST track](../../docs/milestones/M2/).

## What is here

| Module | Holds |
|---|---|
| `entry` | entries, their order (key ascending, timestamp descending), range tombstones, key ranges |
| `codec` | varints, CRC32C, compression and the clear envelope (`payload ‖ codec ‖ crc32c`) |
| `crypt` | `Keyring`, `Cipher`, the section AAD and `seal_section`/`open_section` (`ciphertext ‖ tag ‖ nonce ‖ crc32c`) |
| `bound` | manifest key bounds: database id in clear, the rest sealed under the database's range key |
| `block` | 32 KiB data blocks: prefix-compressed keys, restarts every 16 entries, a table of key heads made on decoding; find, seek and iterate |
| `heads` | key heads: the bytes behind a shared prefix as integers, and the SIMD search over them |
| `ribbon` | the Ribbon filter (band 128, 7 bits, ~0.8% false positives, ~7.4 bits per key) |
| `zone` | zone maps on chosen columns and the predicates they rule out |
| `index` | index partitions: one fence, handle, timestamp range and zone set per block, and the fences' heads |
| `meta` | the directory (`SstMeta`, one row per database, MAC'd) and its manifest form |
| `section` | a database's section and its in-memory page, searched without decoding |
| `region` | a small database's metadata region decoded as one in-memory page |
| `footer` | the header and the footer that names the directory |
| `writer` | `SstWriter`: streams sorted entries, sealing each section under its database's key |
| `read` | `RangeRead`, the only way bytes come in; `MemObject` and `Counting` for tests |
| `source` | `Sections`, the decoded-section boundary; `Out`, where a decode writes; `Uncached`, `Memo`, `HeapOut` |
| `decode` | the decode hooks: open in the `Out`'s scratch, write the page (codec, a section's table) |
| `cached` | `impl Sections for pscale_cache::CachedObject`: decoded once per miss into managed pages |
| `reader` | `open` from the object alone; `Sst::get`: two reads for a small database, three for a large one |
| `scan` | scan planning: MVCC-safe block skips, coalesced reads, rounds of bounded width |
| `manifest` | `SstSet`: the bucket manifest's SSTs, drops and heat hints, with sealed bounds |
| `merge` | the reference merge of versions and tombstones at a snapshot |

## What is not here yet

Out-of-line large values, compaction and folds. The adapter puts every section under the object's
one cache class; metadata sections in the meta pool want a second handle.

## Benchmarks

`cargo bench -p pscale-sst`: `block/seek_32k`, `block/find_32k` and `block/fill_32k` (a point lookup through the head table, and making it), `block/iter_32k`, `filter/ribbon_query`,
`read/get_warm` (every section opened on each get), `read/get_decoded` (sections already decoded,
in a `Memo`), `read/get_cached` (every section a hit in `pscale-cache`'s managed pages), `read/open_sealed_32k` (CRC, AEAD and LZ4 of one block, as on a miss),
`write/sst_8mib`. `scripts/rustfs.sh` also runs `tests/endpoint.rs` against RustFS.
