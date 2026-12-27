# M2: the key-value core

**Roadmap:** [proposal §10](../../proposal.md): buckets, Raft txlog, folder, manifests, MVCC,
single-range transactions, simulator in CI. Exit: the simulator runs N seeds a night with fault
injection and loses no acknowledged commit.

M2 is built by parallel tracks. Each writes its own part spec, with every section and the size
caps of a milestone spec, and owns an AC range so ids never collide: **Txlog** AC-1..19, **SST**
AC-20..39, **Cache and blob** AC-40..59, **MVCC and txn** AC-60..79, **Crypto** AC-80..89, **Compaction** AC-100..119, **Storage path** AC-120..149,
**Speed** AC-250..269, **Upkeep** AC-470..489. A
track adds its row below with its part. Starting citations: Txlog OQ-10, NFR-A3; SST OQ-17,
OQ-18; Cache and blob OQ-34, OQ-19.

## Parts

| Part | Track | Crates |
|---|---|---|
| [txlog](txlog/SPEC.md) | Raft txlog | `pscale-raft`, `pscale-logstore`, `pscale-txlog` |
| [mvcc](mvcc/SPEC.md) | MVCC and transactions | `pscale-clock`, `pscale-bucket` (memtable MVCC), `pscale-txn` |
| [sst](sst/SPEC.md) | SST format | `pscale-sst` |
| [cache-blob](cache-blob/SPEC.md) | Cache and S3 client | `pscale-blob`, `pscale-cache` |
| [crypto](crypto/SPEC.md) | the crypto module (OQ-42) | `pscale-crypto` |
| [pages](pages/SPEC.md) | Managed pages, direct I/O and revoke (OQ-48, OQ-49) | `pscale-cache` |
| [compaction](compaction/SPEC.md) | Compaction and zstd in managed scratch (OQ-54) | `pscale-fold`, `pscale-sst`, `pscale-cache` |
| [storage](storage/SPEC.md) | The storage path: flush, manifest, merged reads, compaction jobs (OQ-58) | `pscale-bucket`, `pscale-fold`, `pscale-txn`, `pscale-sst` |
| [speed](speed/SPEC.md) | Reads, flush and compaction over many shapes of rows, against Postgres 17 | `pscale-sst`, `pscale-cache`, `pscale-bucket`, `pscale-store`, `pscale-fold` |
| [upkeep](upkeep/SPEC.md) | Merges for dead rows alone (OQ-95) | `pscale-sst`, `pscale-fold` |
| [dropped](dropped/SPEC.md) | The space of dropped tables and indexes, and of rows written anew (OQ-101) | `pscale-sst`, `pscale-fold`, `pscale-catalog` |
| [checked](checked/SPEC.md) | Files read again and checked before what they replace goes (OQ-121) | `pscale-sst`, `pscale-fold`, `pscale-bucket`, `pscale-store` |
