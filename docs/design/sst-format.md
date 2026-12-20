# SST format v2: the bytes

**Status:** M2, 2026-12-20; v2 seals every section under its database's key (OQ-48). The byte layout of the table file and of the bucket manifest's SST
set that [storage format](storage-format.md) designs; the reasons are there and in
[decisions](../decisions.md) OQ-17 to OQ-19, OQ-43 and OQ-48. Code: `crates/sst`. No v1 object was
ever stored, so v2 readers refuse v1.

Integers are little-endian unless named `be`. `varint` is LEB128 (u64, at most 10 bytes).

## 1. Entries and their order

An entry is `(user key, ts, kind, value)`. `ts` is the commit timestamp as the order-preserving
u64 of `pscale-clock`'s `Timestamp` (opaque here). `kind` is `Put = 1` or `Delete = 2`; a Delete
has an empty value. Entries are ordered by user key ascending, then `ts` descending, so a read at
`t` seeks to `(key, t)` and the first entry it finds is the answer. One `(key, ts)` appears once.
Range deletes are not entries (§5).

Bounds, refused by the writer: key ≤ 8 KiB, value ≤ 1 MiB (larger values go out of line in a
later milestone, [storage format](storage-format.md) §2).

## 2. Envelope

Every section that is read on its own (data block, index partition, filter partition, database
section) is stored **sealed**:

```
seal(payload ‖ codec: u8) ‖ tag: 16 B ‖ crc32c(sealed ‖ tag): u32
```

`codec` is `0` none, `1` lz4 (block format), `2` zstd. A compressed payload starts with its
uncompressed length as a varint and is kept only when it saves at least 1/8; otherwise codec 0.
Compression runs before encryption, since ciphertext does not compress.

`seal` is AES-256-GCM through `pscale-crypto` under the **SST key of the section's database**,
`sst_key(DEK, sst_id)` ([security](security.md) §3.1), with nonce `Nonce::from_counter(offset)`
(the section's offset in the object: unique under one SST key, since the key differs per SST and
database) and 34 bytes of associated data

```
"PSST" ‖ version: u32 (2) ‖ sst_id: u128be ‖ db_id: u64be ‖ key_version: u32 ‖ kind: u8 ‖ offset: u64be
```

where `kind` is 1 data block, 2 index partition, 3 filter partition, 4 database section. A section
copied to another offset, SST, database, key version or kind fails to open.

A handle is `(offset: u64, len: u32)` and covers the whole envelope. The CRC covers the
ciphertext, so a cache or a scrubber checks integrity **without a key**; a reader checks it,
then the tag, then decodes. Any failure is an error, never data. A key the keyring will not give
(revoked, disabled, unknown) is `Revoked`, never a corruption.

The cell's own ranges (the directory, `/sys`) use the reserved `db_id` 0, whose DEK is wrapped by
the bucket key like any other.

## 3. Data block

Target 32 KiB uncompressed. A block is cut before an entry that would take it past 32 KiB, so a
block holds more than 32 KiB only when one entry does. A block never holds two values of the
writer's **boundary prefix** (the leading `db_id ‖ table_id` bytes of the key, a length given by
the caller), so it never spans two databases or tables. Its database is the leading `db_len`
bytes (8: the big-endian `db_id`), and every key is at least `db_len` bytes long.

```
entry*  restarts: u32 × R  R: u32
entry := shared: varint  unshared: varint  vlen: varint  key[shared..]  ts: u64be  kind: u8  value
```

`shared` is the length of the prefix the user key shares with the previous entry's, and is 0 at a
restart point, every 16 entries. A seek binary-searches the restarts, then walks at most 15
entries. Decoding borrows key suffixes and values from the block.

## 4. Index partitions and zone maps

A partition is `count: varint ‖ entry × count ‖ offset: u32 × count`, where each offset is the
entry's position from the start of the payload: a point read binary-searches the fences in place
without decoding the partition. One entry per data block, in block order:

```
entry := last_key_len: varint  last_key  last_ts: u64  handle  entries: u32  min_ts: u64  max_ts: u64
flags: u8 (bit 0: the block's last user key continues in the next block)
zone_count: u8  zone*
zone := col: u16  nulls: u32  values: u32  min_len: u8  min  max_len: u8  max  max_truncated: u8
```

`handle` is `offset: u64 ‖ len: u32` (12 B). A reader refuses a block handle outside the data
region `[16, 16 + data_bytes)`. Partitions are cut at 32 KiB (so 16 to 64 KiB as the design says)
and at every change of database, so each is sealed under one database's key. `min`/`max` are the
memcomparable bytes of the column (the SQL layer's order-preserving encoding), from the caller's
`ZoneExtractor`, over the block's Put entries. They are truncated to 16 bytes: a truncated `min` is
still a lower bound; a truncated `max` is marked, and a reader treats it as "every string with
this prefix". Only the columns the caller chooses are mapped.

**When a block may be skipped (§5 of [storage format](storage-format.md)):** by its zone map only
if the SST has no older overlapping data in the bucket (`SstSet::has_older_overlap`) and the
block's `continues` flag is clear, so skipping it cannot expose an older version of one of its
keys in the next block. Otherwise the scan keeps the block for its keys, versions and tombstones
and skips only value evaluation. By `min_ts > read_ts` a block is always skippable: every version
in it is invisible.

## 5. Range tombstones

Range tombstones live in their database's section (§7), not in data blocks, so a reader has them
whenever it can read that database: `count: varint` then `(start, end, ts)` sorted by start, keys
length-prefixed. A tombstone belongs to the database of its start and ends at or before the end
of that database's prefix (`DROP DATABASE` is exactly that whole prefix).
A range tombstone hides every version with `ts' < ts` of every key in `[start, end)`. Strictly
less: a transaction that truncates and then inserts commits both at one timestamp, and its
inserts must survive; the transaction layer drops its own earlier writes in the range when it
issues the range delete. A filter or a key range that rules a key out of an SST never rules out
that SST's tombstones. At most 1,024 and 64 KiB of them per SST: every writer, a fold included,
cuts a new SST at the cap, and their bytes count against `SstSet`'s 2 MiB. A `TRUNCATE` writes
one.

## 6. Filter partitions (Ribbon)

One filter per partition of consecutive user keys of one database, cut once it holds 64 Ki hashes (≤ 64 KiB at
7.35 bits a hash), over the distinct user keys and, with a distinct domain byte, over each of the caller's key prefix lengths
(prefix filters for scans bounded by a key prefix). Standard Ribbon (Dillinger and Walzer, 2021),
band width 128, 7 result bits: false-positive rate 2⁻⁷ ≈ 0.8%, ~7.3 bits per key at ε = 0.05.

```
n: u32  m: u32 (slots)  seed: u32  r: u8  bits: r × (⌈m/64⌉ + 1) u64
```

Hash, exactly: a key's base hash is `b = XXH3-64(key, 0)`, a prefix's `XXH3-64(prefix, 2⁶³)`, so a
prefix never matches a whole key. A partition built with seed `s` uses `h = b` for `s = 0` and
`h = mix(b ⊕ s·0x9E3779B97F4A7C15)` otherwise, with `mix` = SplitMix64's finalizer, so a retry needs
only the base hashes. `m ≥ 128` always; `start = ⌊h·(m−127) / 2⁶⁴⌋`;
`coeff = (mix(h) << 64 | mix(h ⊕ 0x9E3779B97F4A7C15)) | 1` as a u128 whose bit `j` is slot
`start + j`, and `result = mix(h ⊕ 0xD1B54A32D192ED03) mod 2ʳ`. Bit `b` of slot `i` is bit `i mod 64`
of word `⌊i/64⌋` of result plane `b`; each plane ends with one zero word, so a query reads three
words per plane without a bounds case. Checked-in vectors pin all of it. The builder retries with
the next seed if banding fails (rare at ε = 0.05), and grows `m` by 1/16 after 8 failures. A query
reads three words per result bit; no false negatives by construction.

## 7. Directory, database sections and footer

An SST holds one or more databases (a pooled bucket folds many into one SST). Everything derived
from keys or values is sealed under its own database's key; the **directory** holds only ids,
lengths, timestamps and handles, in clear ([security](security.md) §3.3). `bytes` is
`len: varint ‖ bytes`.

```
directory := version: varint (2)  object_len: u64  entries: varint  data_bytes: varint
  min_ts: u64  max_ts: u64  codec: u8  boundary_len: u8  db_len: u8 (8)
  prefix_lens: bytes (one u8 each, at most 4)  zone_count: u8  zone_col: u16 × zone_count
  db_count: varint  (db_id: u64be  key_version: u32  data_start: u64  data_end: u64  section: handle) × db_count
```

stored in the unsealed envelope `payload ‖ 0: u8 ‖ crc32c: u32`. Databases are in `db_id` order,
their data ranges disjoint and in the same order. One **database section** per database, sealed
(kind 4):

```
section := entries: varint  min_key: bytes  max_key: bytes
  index_count: varint  (last_key: bytes  last_ts: u64  handle) × index_count
  filter_count: varint  (first_key: bytes  last_key: bytes  handle) × filter_count
  tombstone_count: varint  (start: bytes  end: bytes  ts: u64) × tombstone_count
```

A database's index and filter handles, and the block handles inside its partitions, must lie in
its own data range or partition region; counts are refused when the bytes left cannot hold them.
The object is laid out header, data blocks, index partitions, filter partitions, database
sections, directory, footer, so the database sections sit inside the open's suffix read when
they fit.

A point read at `(key, t)` finds the database `key[..db_len]` in the directory (none: absent, no
read), opens its section, then takes the first partition, then the first block, whose `(last_key,
last_ts)` is at or after `(key, t)` in entry order: that block holds the first entry at or after
`(key, t)`, which is the answer, even when the key's versions straddle a block or partition edge.
So a cold point read is three reads (filter, index partition, block) once the SST is open. The
directory is about 40 B per database, a section about 50 B per partition, ~3 KiB for a 256 MiB
SST. The directory and every section are written twice: in the file, and returned to the caller
as `SstMeta`, which the manifest stores so a hot open makes no request. `SstMeta` keeps the
sections sealed; they are opened through the same decode hook as blocks, so their plaintext lives
only in the cache's managed pages and is revoked with them (OQ-48).

```
header (16 B): magic "PSCALSST" ‖ version: u32 ‖ 0: u32
footer (36 B): directory handle (12 B) ‖ object_len: u64 ‖ version: u32 ‖ crc32c of those 24 B: u32 ‖ magic
```

A cold open is one suffix read of 16 KiB: the footer names the directory, which is inside that
read unless it is over 16 KiB − 36 B, when one more read fetches it; a database section outside
the read costs one more read the first time that database is touched.

## 8. Determinism

The writer's output is a function of its entries, its options, its `sst_id` and the database
keys only: no clock, no randomness, no hash-map order. Keys derive from the DEK and the `sst_id`,
nonces from offsets, and the `sst_id` is chosen by the folding leader and named in the fold record. A zone replica that folds the same entries gets the same bytes, so the SHA-256 in
the fold record matches (OQ-21).

## 9. Manifest SST set

`SstSet` is the part of the bucket manifest this crate defines; `pscale-bucket` wraps it with the
epoch and the conditional write. The payload, sealed in the §2 envelope (codec 0) and refused
over 2 MiB, is

```
version: u8 (1)  sst_count: varint
(sst_id: u128  level: u8  seq: u64  clip: range  directory: bytes  sections: bytes (§7, sealed)) × sst_count
drop_count: varint  (start: bytes  end: bytes  ts: u64) × drop_count
heat_count: varint (≤ 64)  (range  weight: u32) × heat_count
range := start: bytes  has_end: u8  [end: bytes if has_end = 1]
```

`seq` orders L0 (higher is newer); drops are `DROP TABLE` and `DROP DATABASE` ranges; every key
is at most 16 bytes (`db_id ‖ table_id`), an id prefix and never key data, so the manifest holds
nothing a database key protects in clear; the encoder refuses a longer one, as does the decoder.
Clips, drops and heat hints are therefore whole databases or tables. Older means: a lower
`seq` in L0, any L0 is newer than L1, L1 than L2, and so on; levels below L0 hold
non-overlapping SSTs.
