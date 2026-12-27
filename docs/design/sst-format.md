# SST format v6: the bytes

**Status:** M2, 2026-12-20; v2 seals every section under its database's key (OQ-48). v3, 2026-12-21: an index entry
says what its block decodes to (OQ-58). v4, 2026-12-22: blocks and index partitions say what lookup
table their page gets (OQ-67). v5, 2026-12-25: a directory row counts what a merge may drop (OQ-95), and its small
numbers are varints. v6, 2026-12-27: a database section holds the sum of its entries and a hash of itself (OQ-121).
The byte layout of the table file and of the bucket manifest's SST
set that [storage format](storage-format.md) designs; the reasons are there and in
[decisions](../decisions.md) OQ-17 to OQ-19, OQ-43 and OQ-48. Code: `crates/sst`. No bucket
that is kept holds an earlier version, so v6 readers refuse them.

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
ciphertext(payload ‖ codec: u8) ‖ tag: 16 B ‖ nonce: 12 B ‖ crc32c(everything before): u32
```

The plaintext of a data block and of an index partition ends with one thing more, `room: u32`: how
many bytes longer than the decoded payload its page is, for the table made on decoding (§3, §4). A
reader sizes the page from it before it decompresses, and refuses a room larger than the payload or
other than the decoded payload calls for.

`codec` is `0` none, `1` lz4 (block format), `2` zstd. A compressed payload starts with its
uncompressed length as a varint and is kept only when it saves at least 1/8; otherwise codec 0.
A database section is always stored with codec 0 (readers refuse another): its page's position
table is sized from the opened plaintext before the page is allocated, so a reader decoding into
managed pages needs no second buffer.
Compression runs before encryption, since ciphertext does not compress.

The seal is AES-256-GCM through `pscale-crypto` under the **SST key of the section's database**,
`sst_key(DEK, sst_id)` ([security](security.md) §3.1). The 96-bit nonce is generated inside the
crypto module (SP 800-38D §8.2.2, the only GCM encryption AWS-LC's FIPS service indicator
approves) and stored after the tag; one SST key seals far fewer than 2³² sections. The 45 bytes
of associated data are

```
"PSST" ‖ version: u32be (6) ‖ sst_id: u128be ‖ db_id: u64be ‖ key_version: u32be ‖ kind: u8 ‖ offset: u64be
```

where `kind` is 1 data block, 2 index partition, 3 filter partition, 4 database section. A block of a
search pack (OQ-72) is sealed the same way as kind 5, with `"PSPK"` and the pack format's own version (1) in front. A section
copied to another offset, SST, database, key version or kind fails to open.

A handle is `(offset: u64, len: u32)` and covers the whole envelope. The CRC covers the
ciphertext, so a cache or a scrubber checks integrity **without a key**; a reader checks it,
then the tag, then decodes. Any failure is an error, never data. A key the keyring will not give
(revoked, disabled, unknown) is `Revoked`, never a corruption.

The cell's own ranges (`/sys`, the cell directory) use the reserved `db_id` 0, whose DEK is
wrapped by the bucket key like any other.

## 3. Data block

Target 32 KiB uncompressed. A block is cut before an entry that would take it past 32 KiB, so a
block holds more than 32 KiB only when one entry does. A block never holds two values of the
writer's **boundary prefix** (the leading `db_id ‖ table_id` bytes of the key, a length given by
the caller), so it never spans two databases or tables. Its database is the leading `db_len`
bytes (8: the big-endian `db_id`), and every key is at least `db_len` bytes long.

```
entry*  restarts: u32 × R  R: u32  n: u16  width: u8  prefix: u8
entry := shared: varint  unshared: varint  vlen: varint  key[shared..]  ts: u64be  kind: u8  value
```

`shared` is the length of the prefix the user key shares with the previous entry's, and is 0 at a
restart point, every 16 entries. A seek binary-searches the restarts, then walks at most 15
entries. Decoding borrows key suffixes and values from the block.

**The head table** takes a point read to its entry without that search (OQ-67). The writer only
chooses its shape, in the trailer: `n` entries, heads of `width & 0x7F` bytes (2, 4 or 8), behind the
`prefix` bytes that all keys of the block begin with (at most 255); the top bit of `width` says that
the table is still to be made. All three are 0 for a block without one. A decoder makes the table in
the page, between the restarts and the trailer, and clears that bit:

```
entry*  restarts: u32 × R  position: u16 × n  head: width bytes × n  prefix bytes  trailer
```

`position` is where an entry starts. `head` is the key's first `width` bytes behind the prefix, zeros
past its end, read as a big-endian number and stored little-endian, so heads ascend as keys do. A
lookup compares the prefix, finds the first head not below the key's, and reads the entry there; heads that
are equal are settled by the entries, and after four of those it falls back to the restarts. The
shape is a function of the entries: the narrowest width that tells at least 15 of 16 keys from the one
before (versions of one key count as told), if the table then takes at most 1/10 of the entries'
bytes; a block of 64 KiB of entries or more, or of one entry, has none. The table counts toward the 32 KiB
at which a block is cut; if only the table would pass it, the block goes without. A writer may be told to give
no block one (`head_tables`).

## 4. Index partitions and zone maps

A partition is `count: varint ‖ prefix: bytes ‖ made: u8 ‖ entry × count ‖ offset: u32 × count`,
where each offset is the entry's position from the start of the payload, `prefix` is what every
fence begins with (at most 255 bytes) and `made` is 0. Its page has the fences' heads behind the
offsets, 8 bytes each as in §3, made on decoding, and `made` 1: a point read searches the heads,
then among fences of equal heads the entries in place. One entry per data block, in block order:

```
entry := last_key_len: varint  last_key  last_ts: u64  handle  size: u32  entries: u32  min_ts: u64  max_ts: u64
flags: u8 (bit 0: the block's last user key continues in the next block)
zone_count: u8  zone*
zone := col: u16  nulls: u32  values: u32  min_len: u8  min  max_len: u8  max  max_truncated: u8
```

`handle` is `offset: u64 ‖ len: u32` (12 B). `size` is the length of the block's page, opened,
decompressed and with its table: a scan sizes its rounds by it, since a sealed 4 KiB may hold a value of 1 MiB; a
scan refuses a block that decodes to another length. A reader refuses a block handle outside the data
region `[16, 16 + data_bytes)`. Partitions are cut at 32 KiB (so 16 to 64 KiB as the design says)
and at every change of database, so each is sealed under one database's key. `min`/`max` are the
memcomparable bytes of the column (the SQL layer's order-preserving encoding), from the caller's
`ZoneExtractor`, over the block's Put entries. They are truncated to 16 bytes: a truncated `min` is
still a lower bound; a truncated `max` is marked, and a reader treats it as "every string with
this prefix". Only the columns the caller chooses are mapped.

**When a block may be skipped (§5 of [storage format](storage-format.md)):** by its zone map only
if the SST has no older overlapping data in the bucket (`SstSet::has_older_overlap`: by
timestamps, with every commit up to its newest folded, OQ-54) and the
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
cuts a new SST at the cap. A database with tombstones has the `tombstones` flag in its
directory row (§7), so a reader knows to open its section even when the key is outside its
range. A `TRUNCATE` writes one.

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
lengths, timestamps, counts and handles, in clear ([security](security.md) §3.3). `bytes` is
`len: varint ‖ bytes`.

```
directory := version: varint (6)  sst_id: u128  object_len: u64  entries: varint  data_bytes: varint
  min_ts: u64  max_ts: u64  codec: u8  boundary_len: u8  db_len: u8 (8)
  prefix_lens: bytes (one u8 each, at most 4)  zone_count: u8  zone_col: u16 × zone_count
  db_count: varint
  (db_id: u64be  data_start: u64  meta_start: u64  flags: u8 (bit 0: has range tombstones)
   data_len: varint  key_version: varint  meta_len: varint  section_len: varint
   entries: varint  dead: varint  hides: varint) × db_count
```

`dead` counts the entries no read needs once every snapshot is above them and no older SST is left out of a merge: deletes, and
versions with a newer one of the same key in this SST. `hides` counts the keys whose oldest entry here is a delete: each was made for a
row in an older SST. A mark that rows are over (OQ-101) is a dead entry, as are those of its rows that are here, and hides as many as it says less these. `min_ts` is a lower bound: an SST merged from others into L0 has the least of theirs. All three counts stop at `u32::MAX`, and range tombstones are in none. OQ-95 says what they are for.

The directory is stored as `payload ‖ mac: 16 B ‖ crc32c: u32`, where `mac` is HMAC-SHA-256 truncated to 16 bytes
under `HKDF(bucket key, "sst-dir" ‖ sst_id)` ([security](security.md) §3.1; the bucket key, not
a database's, since the directory spans databases and BYOK must not gate co-tenants): a
directory row removed or altered in the object fails to open instead of turning a database's
reads into "absent". Databases are in `db_id` order, their data ranges disjoint and in the same order. A
database with only range tombstones in this SST still has a row and a section. One **database
section** per database, sealed (kind 4):

```
section := entries: varint  sum: u64  min_key: bytes  max_key: bytes
  index_count: varint  (last_key: bytes  last_ts: u64  handle) × index_count
  filter_count: varint  (first_key: bytes  last_key: bytes  handle) × filter_count
  tombstone_count: varint  (start: bytes  end: bytes  ts: u64) × tombstone_count
  hash: u64 (XXH3-64 of the section before it)
```

`sum` is that of the database's entries, each hashed and added modulo 2⁶⁴, so it doesn't depend on their order (OQ-121). With
`fold(a, b)` the two halves of the 128-bit product xored, `A = 0x9E3779B97F4A7C15` and `B = 0xD1B54A32D192ED03`, an entry's hash is
`fold(fold(XXH3-64(key, 0) ⊕ A, v ⊕ B) ⊕ B ⊕ kind, ts ⊕ A)`. `v` is the value's XXH3-64 with the seed `0x70736361_6C652D76`; a value of 129 to
256 bytes is hashed in two parts, the first 128 bytes and then the rest with that hash as its seed. It finds accidents, not attackers, and
since it could confirm a guess of a row it is held only here, sealed. Whoever scans a section for a merge checks `hash`; a point read
doesn't.

The object is laid out header, data blocks, then for each database its **metadata region**:
its index partitions, its filter partitions and last its section, then the directory and the
footer. The row's `meta_start`/`meta_len` cover the region and the section is its last
`section_len` bytes. A database's block handles must lie in `[data_start, data_end)` and its
index and filter handles inside its region; counts are refused when the bytes left cannot hold
them. A database is **small** in an SST when its region is at most 64 KiB (up to ~60 Ki keys of
200 B rows: nearly every pooled database), else **large**.

A point read at `(key, t)` finds the database `key[..db_len]` in the directory (none: absent, no
read). It takes the first index partition, then the first block, whose `(last_key, last_ts)` is
at or after `(key, t)` in entry order: that block holds the first entry at or after `(key, t)`,
which is the answer, even when the key's versions straddle a block or partition edge. For a
small database the region is one range read (section, filter and index together), so a cold
point read is **two reads after open**: region, block. For a large database the section comes
from `SstMeta` (below), so it is three: filter, index partition, block, as in v1.

The writer returns `SstMeta`: the directory plus, for each large database (at most ~20 per
256 MiB SST), its key range as a sealed bound pair (§9) and its sealed section (~3 KiB per
256 MiB, v1's top-index budget). The manifest stores it, so a hot open makes no request, and
`touches` and `has_older_overlap` work per key range for large databases and per database for
small ones. Small databases cost the manifest about 40 B a row. A bucket holds at most 1,024
databases (NFR-S7), an L1+ level's SSTs partition them, and L0 is at most 20 SSTs deep (`l0_files_max`), so small
rows take at most about (20 + levels) × 1,024 × 40 B ≈ 960 KiB at 4 levels; large databases bring
~3 KiB per 256 MiB of their data, which a ~256 MiB bucket bounds (a bucket whose manifest
outgrows 2 MiB splits).

```
header (16 B): magic "PSCALSST" ‖ version: u32 ‖ 0: u32
footer (36 B): directory handle (12 B) ‖ object_len: u64 ‖ version: u32 ‖ crc32c of those 24 B: u32 ‖ magic
```

A cold open is one suffix read of 16 KiB: the footer names the directory, which is inside that
read unless it is over 16 KiB − 36 B (an SST of more than ~360 databases), when one more read
fetches it.

## 8. Determinism

The writer's **plaintext** is a function of its entries, its options and its `sst_id` only: no
clock, no hash-map order, no padding. The ciphertext is not, because the module draws each nonce.
So the fold record carries a **content digest**, SHA-256 over every section's plaintext (`payload ‖ codec`, and `room` where §2 has it)
in offset order and then the directory's payload (last, as the writer streams it), and a zone replica that folds the same entries
checks its digest against it (OQ-21); its local sections have the same offsets and lengths, and
each opens on its own.

## 9. Manifest SST set

`SstSet` is the part of the bucket manifest this crate defines; `pscale-bucket` wraps it with the
epoch, the conditional write and the manifest MAC ([security](security.md) §3.4), which is what
authenticates the directories it holds. The payload, in
the unsealed envelope `payload ‖ 0: u8 ‖ crc32c` and refused over 2 MiB, is

```
version: u8 (1)  sst_count: varint
(sst_id: u128  level: u8  seq: u64  clip: range  meta: bytes (§7: directory, large rows' bounds and sections)) × sst_count
drop_count: varint  (range  ts: u64) × drop_count
heat_count: varint (≤ 64)  (range  weight: u32) × heat_count
range := start: bound  has_end: u8  [end: bound if has_end = 1]
bound := id: bytes (≤ 16: db_id ‖ table_id)  rest: bytes (empty, or key_version: u32 ‖ sealed)
```

`seq` orders L0 (higher is newer); drops are `DROP DATABASE` ranges; every key
splits into an id prefix of at most 16 bytes, in clear, and the rest of the key, sealed as
`key_version ‖ ciphertext ‖ tag ‖ nonce` under `HKDF(DEK, "range")` of the prefix's database at
that key version, with associated data `"PSRG" ‖ db_id: u64be ‖ key_version: u32be ‖ role: u8 ‖ id`, where role is
1 clip start, 2 clip end, 3 drop start, 4 drop end, 5 heat start, 6 heat end, 7 SST range start,
8 SST range end, 9 and 10 the start and end of a bucket's part of a search index. A bound is sealed once, when it is created, and its bytes are carried through
every later encode, so manifest rewrites seal nothing. So clips (a split by primary-key range), drops and heat hints keep key
granularity and the manifest holds no key bytes in clear. A key-granular bound's two ends share
one database; a range across databases has id-only bounds. A reader that cannot get a database's
key keeps its sealed bounds opaque; nothing else needs them (OQ-48 excludes that database from
folds and compactions).

**Revoked and dropped databases pin little.** A fold or compaction omits data under a drop that
covers a whole database without needing its key, so dropped databases pin nothing. A revoked
database's rows stay in their input SSTs: such an entry is clipped to the database's id range and
its `meta` keeps only the directory header and that database's rows (the manifest MAC
authenticates it; the object's directory MAC is checked only on a cold open from the object).
One `sst_id` may appear in several entries with disjoint clips. A revoked database so costs about
a row per SST it spans, and a bucket that holds more than 64 revoked databases moves them out. Every key is at most 8 KiB, refused by the encoder as by the decoder. Older means: a lower
`seq` in L0, any L0 is newer than L1, L1 than L2, and so on; levels below L0 hold
non-overlapping SSTs.
