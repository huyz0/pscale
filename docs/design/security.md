# Security: threat model, keys, identity and tenant isolation

**Status:** proposal v1.1, 2026-12-20. Written from the security review of
[architecture](../architecture.md) v1.0. The architecture's §11 is the summary; this note holds
the detail and the reasons. Decisions: OQ-31 (keys and nonces), OQ-32 (node identity and blast
radius), OQ-33 (crypto-shredding) in [decisions](../decisions.md).

## 1. What changed from v1.0, and why

| v1.0 said | Why it was wrong | Now |
|---|---|---|
| Log nonces from (group, log index) | Raft overwrites an uncommitted index in a new term with different content, and one entry batches many records of one database: the same (key, nonce) encrypts two plaintexts, which leaks their XOR and the GHASH key | a key from (group, term, ⌊index / 1024⌋) and module-chosen nonces (§3) |
| SST nonces from (SST id, offset) | safe only if an SST id is never reused; a leader that crashes between PUT and fold record could reuse it | random 128-bit SST ids, `If-None-Match: *`, per-SST key (§3) |
| "Encrypted at rest" | fence pointers, top index, zone maps, filters, footer key range and dictionaries were plaintext, so S3 readers learned keys and values, also after a crypto-shred | encrypted under the database's key; only ids, lengths, timestamps and checksums stay clear (§3.3) |
| Checksums protect metadata | CRC and SHA detect corruption, not forgery; anyone with S3 write could roll back a manifest | MACs on metadata objects, epoch rollback refused (§3.4) |
| A compromised node reaches only its groups | its IAM role can unwrap any key and GET any object in the cell; compactor, gateway and query roots need plaintext of databases they do not lead | stated: reach is the cell; made visible by encryption context (§4) |
| Crypto-shred within 24 h | versioning and Object Lock keep the wrapped key; KMS deletion waits ≥ 7 days; branches share keys | unversioned key store; branch references (§3.5) |

## 2. Threat model

Actors, abilities and limits are the table in [architecture §11.1](../architecture.md). Three
actors were added in v1.1: a holder of S3 *write* access, a byzantine authenticated node, and a
tenant-configured external endpoint (JWKS, log sink).

## 3. Keys, nonces and integrity (OQ-31)

### 3.1 Hierarchy

```
cell key (KMS, never leaves KMS)
 └─ bucket key (wrapped in the key store; unwrapped once per bucket open per node, TTL 1 h)
     ├─ SST directory MAC key = HKDF(bucket key, "sst-dir" ‖ sst_id)   (OQ-48)
     └─ database data key, DEK (wrapped by the bucket key, or by the customer's key under BYOK)
         ├─ SST key   = HKDF(DEK, "sst" ‖ sst_id)
         ├─ range key = HKDF(DEK, "range")          manifest key bounds (OQ-48)
         └─ log key   = HKDF(DEK, "log" ‖ group_id ‖ term ‖ ⌊index / 1024⌋)
 cell integrity key (KMS GenerateMac, or HKDF from an unwrapped cell secret): MACs metadata
```

- **Derivation encoding** (persisted: every SST block and log record is encrypted under it):
  HKDF-SHA-256 with the DEK as input key material, an empty salt, a 32-byte output, and info =
  the label and each part in order, each preceded by its length as a big-endian u32. `sst_id` is
  a 16-byte big-endian u128; `group_id`, `term` and `⌊index / 1024⌋` are 8-byte big-endian u64.
  `pscale_crypto::sst_key` and `log_key` implement it, pinned byte by byte by a test.
- KMS calls scale with bucket opens, which scale with nodes, not databases. A wake storm of
  100k databases touches far fewer buckets. Cold opens are rate-limited cell-wide after a
  restart, as NFR-O9 does for GETs.
- BYOK databases (v1, OQ-48) wrap their DEK under the customer's key instead, and count against
  the customer's KMS quota. Revocation is detected by a re-unwrap at ≤ 60 s for those databases
  only, or applied at once through the revoke API (§3.5, NFR-X3).
- Every unwrap carries KMS encryption context `{cell, bucket}` (and `db_id` for BYOK), so
  CloudTrail is an audit trail pscale cannot alter.
- Unwrapped keys live in `mlock`ed memory, are zeroized on drop, and core dumps are off.
- Rotation: every database row of an SST's directory carries its key version. Rewrapping is per bucket; re-encryption
  happens through compaction. A node compromise forces rotation of every bucket key in its cell.

### 3.2 Nonces

- **SST sections:** AES-256-GCM under the SST key of the section's database, with a 96-bit nonce
  generated inside the crypto module and stored with the section (OQ-48): AWS-LC's FIPS service
  indicator approves GCM sealing only with an internal IV (`e_aes.c`, SP 800-38D §8.2.2), and
  one SST key seals far fewer than 2³² sections. The SST id is the
  first 128 bits of SHA-256 over a random 128-bit base logged in the `Freeze` or `Compact` record,
  the leader's term and the output's number (OQ-58), so a zone replica rebuilding the SST can
  derive the same keys, and checks the `Installed` record's content digest over the plaintext
  sections (OQ-21). The PUT carries `If-None-Match: *`; a collision is refused, never overwritten.
- **Log records:** AES-256-GCM under the log key, with a nonce generated inside the crypto
  module and stored beside the ciphertext, by the same FIPS rule (OQ-31, OQ-42 rule 5). Each
  database's records of one entry are sealed together as one segment, so an entry costs one nonce
  draw per database, not per record (OQ-50). A new term gives a new key, and one log key seals
  one stored segment an entry of 1,024 entries at most, and a nonce more for each window that Raft
  refuses, far below 2³² (OQ-50).
- **Memtable spill and NVMe cache entries:** spill uses a per-spill-file random key; cache
  entries are stored as the sealed sections they came from, never decrypted on disk.
- **A simulator property** asserts that no (key, nonce) pair is ever used for two different
  plaintexts across failover, log truncation, recovery and re-fold. Simulation seals with
  `pscale_crypto::SeededAead` (nonces from the run's seed), which only a `sim` or test build has.

### 3.3 What stays in clear

Only ids, lengths, timestamps, format versions, checksums, and how many entries and dead ones a database has in
each SST (OQ-95). Everything derived from keys or
values is encrypted under its database's DEK: fence pointers, index partitions, Ribbon filters,
zone maps, each database's key range and range tombstones, and compression dictionaries. A pooled SST is cut at database
prefixes (§5.4 of the architecture), so each index and filter partition belongs to one database.
The manifest carries key bounds as a clear id prefix plus the rest of the key sealed under the
database's DEK ([SST format](sst-format.md) §9). An SST's directory is MAC'd under the bucket's
`db_id` 0 key. Section AEAD associated data binds (format, sst_id, db_id, key version, section kind, offset), so a
section moved to another place fails to decrypt ([SST format](sst-format.md) §2). `table_id` is not
bound: (sst_id, offset) already names one place, and an index or filter partition spans tables.

### 3.4 Metadata integrity

- Manifests, directory entries, project records, group config records, the cell membership
  record and fold records carry a MAC under the cell integrity key, covering their epoch and
  what they have folded (`folded_through` and `freeze_index`, OQ-58).
- Readers remember the highest epoch they have seen per bucket and refuse a lower one, so
  restoring an old S3 version is detected.
- Txlog segments carry a MAC chained over the previous segment of the same group.

### 3.5 Plaintext in memory, direct I/O and revocation (OQ-48)

- **Decoded SST sections live in one place:** the cache's **managed pages** (`pscale-cache`), an
  arena that is `mlock`ed, `MADV_DONTDUMP`, charged against the node budget by decoded size, and
  zeroized when a page is freed. A page is tagged with its database and that database's key
  epoch. A node that cannot lock the arena (`RLIMIT_MEMLOCK`, no `CAP_IPC_LOCK`) refuses to start,
  unless the node-local setting `allow_unlocked_pages` is on (tests and development only).
- **Search segments** (OQ-72) are decrypted into managed memory under the same rules: locked, left out of
  dumps, charged, tagged, zeroized when freed. An open index holds its files, so revoking also closes it.
- **No SST bytes through the kernel page cache:** the NVMe tier stores only sealed sections and
  reads and writes them with `O_DIRECT` into 4 KiB-aligned buffers; no data file is mapped. S3
  bodies go from the socket to a reused buffer to the decode hook.
- **Decode once, on a miss:** the cache calls the SST decode hook (CRC, keyring, AEAD open,
  decompress) once per miss; a hit reads the managed page and pays neither the tag nor the codec.
  A hook that answers `Revoked` caches nothing, and its buffers are zeroized.
- **Other plaintext of a database** (memtable rows, intents, decrypted log records, executor
  batches, wire buffers) lives in its group's memory, not in pages. Revocation reaches it by
  ending the database's sessions, refusing its writes, parking its log tail (NFR-X3) and then
  dropping its memtable rows and log keys; the memtable arena is zeroized when freed.
- **Revoke API:** `revoke(db_id)` bumps the database's key epoch and drops its unwrapped DEK and
  SST keys (zeroized). The epoch check and a page's insert happen under the same shard lock as
  revoke's sweep, so a decode that started before the bump is dropped, never inserted after the
  sweep. Revoke zeroizes and frees every unpinned page of that database before it returns and
  marks pinned ones, which the last guard zeroizes; it reports both counts. A scan pins the blocks
  it is at and at most 16 whose long values it lent to the rows in hand. A suspended portal copies
  those rows, gives its blocks back to the cache and keeps its place, as does a scan served to
  another node between two chunks. Revoke waits up to 1 s for marked pins and reports any left:
  those of a statement still running that waits, for a client slow to take a full buffer, a row
  lock or the other side of a join. They end with their session, which revocation ends too. It is called by the KMS
  re-unwrap loop (≤ 60 s), by `DROP DATABASE`, by the customer's revocation through the control
  plane, and by an operator. Re-granting bumps the epoch again; pages fill on demand.
- **Folds and compactions** exclude a revoked database: its rows stay in their input SSTs, which
  stay live through an entry clipped to that database's id range and holding only its directory
  rows, and the output holds the others. Data under a whole-database drop is omitted without a
  key, so dropped databases pin nothing ([SST format](sst-format.md) §9). The
  fold record names the excluded `db_id`s and each included database's key version, so a zone
  replica builds the same plaintext. NVMe entries of a revoked database stay sealed and
  unreadable; they are dropped lazily or by `purge(db_id)`.

### 3.6 Crypto-shredding (OQ-33)

- Wrapped DEKs and bucket keys live in a separate key-store bucket per cell, **unversioned, without soft delete, and
  without Object Lock**. `DROP DATABASE` past retention deletes its wrapped DEK there, the only
  copy; with no DEK the database's SSTs and log records are unreadable, wherever their versions
  are kept. This meets FR-M8's 24 h without waiting on KMS key deletion (≥ 7 days).
- A branch or PITR child keeps a reference to its parent's DEK. The parent is shredded only
  after the last child is rewritten under its own key or dropped; the shred deadline counts from
  then.
- The data bucket keeps versioning with a `NoncurrentVersionExpiration` rule ≤ 30 days, and
  Object Lock only on txlog segments, manifests and config records for the PITR window. 35-day
  dedicated PITR plus 30 days of noncurrent versions stays inside FR-M8's retention + 30 days.
- DR replication (v2) copies only the data bucket; the key store is replicated separately so a
  shred reaches both.

## 4. Node identity and blast radius (OQ-32)

- **Certificates:** ACM Private CA, keyed in KMS, ≤ 24 h, renewed at 12 h. A node may join a cell
  only if a signed admission record for its instance identity is in the cell membership record,
  written by an operator action with a CAS. Revocation = removing the record plus a short
  certificate life.
- **Role, not just identity:** a Raft message's `from` must equal the peer certificate's node id
  and be a member of the group's configuration; otherwise it is dropped and counted. Gossip
  accusations are rate-limited per accuser (Lifeguard), and a simulator scenario runs one
  authenticated byzantine gossiper.
- **Who holds plaintext:** leaders and zone replicas of a bucket; the compactor for that bucket
  (compaction runs only on the bucket's leader or zone replicas, never on an arbitrary node);
  gateways see result bytes; roots of distributed queries see fragment results. Log-only voters
  hold no keys while they only vote.
- **Honest blast radius:** the node IAM role can unwrap any bucket key in its cell and GET any
  object. A compromised node therefore compromises its cell. The controls make it visible, not
  impossible. A key broker that checks the caller against group configuration before unwrapping
  is the reopen path (OQ-32). Tenants that need a smaller radius use a dedicated cell.

## 5. Connection and authentication

- **One database per connection:** if SNI, the startup `database` and `options=endpoint` are all
  present, they must resolve to the same `db_id`, or the connection is refused. The allowlist and
  authentication run against that `db_id`. An unknown database and a failed authentication give
  the same SQLSTATE (`28P01`), so names cannot be enumerated.
- **Before authentication:** caps on unauthenticated connections per node and per IP; 5 s
  authentication timeout; maximum startup and password message sizes; a non-TLS StartupMessage
  is refused in production; TLS resumption limits; ECDSA certificates; backoff per (project,
  role) after failures. None of it counts toward the session budget until authentication
  succeeds.
- **SCRAM:** SCRAM-SHA-256, and SCRAM-SHA-256-PLUS where the client offers channel binding.
- **JWT/OIDC:** algorithm allowlist (no `none`, no HS/RS confusion); `iss` and `aud` required and
  bound to the project; `exp` and `nbf` with ≤ 60 s skew; `kid` rotation; one bounded JWKS cache
  per node; JWKS fetched through an egress allowlist that denies link-local (169.254.0.0/16),
  private ranges and the cluster's own endpoints; maximum token lifetime 1 h unless `jti` replay
  checks are on; verification counts against the per-IP authentication budget.
- **Cancel:** the cancel key keeps a full 32-bit random secret, with the node id in the PID
  field; protocol 3.2's longer keys where the client supports them. Cancels are rate-limited per
  source IP and forwarded only to gossip members; a forged one is dropped silently.
- **Roles:** project-scoped records in `/sys/project/{id}`, colocated with the directory; a
  `DROP ROLE` or password change bumps the project version and reaches every gateway in ≤ 5 s,
  tested. A database's `pg_authid` view joins the project records.

## 6. Tenant isolation in one process

- **Storage:** every call carries the session's `db_id`; the bucket layer refuses a key outside
  that prefix (NFR-T3).
- **Cluster-global names:** Postgres has namespaces that are not key-prefixed. Each is scoped:
  backend PIDs and `pg_terminate_backend`/`pg_cancel_backend`, `pg_stat_activity`, `pg_locks`,
  `pg_stat_statements`, advisory-lock keys, LISTEN channel names, `PREPARE TRANSACTION` GIDs,
  sequence caches, what serializable transactions read and OID-keyed catalog caches. In the SQL, executor and
  transaction crates every in-memory map is keyed by `DbScoped<K>`; a check refuses a map keyed
  by a bare OID or integer there, and these names are NFR-T3 fuzz targets.
- **Plans and RLS:** the plan cache key includes the current role, `row_security` and whether RLS
  applies, as Postgres tracks `rewriteRoleId`. Two maps are found by
  content instead of `DbScoped<K>` (OQ-122): table definitions, and plans stripped of literal values, texts and counts (the sizes of the tables they were made for stay). Each project has its own once projects exist, and BYOK databases are in neither. The gateway classify cache is keyed by `db_id` and
  catalog version. Postgres's `rowsecurity.sql` and `select_views.sql` run as gates. Ported
  builtins carry Postgres's leakproof flags exactly, and non-leakproof quals stay above
  security-barrier views and RLS quals. SECURITY DEFINER functions pin `search_path`; `public`
  has no CREATE by default (Postgres 15 behaviour).
- **Executor identity:** `db_id` and the session user come only from the authenticated stream
  header. `SET ROLE` and `SET SESSION AUTHORIZATION` are validated on the executor.
  Cross-database names (`db.schema.table`) are refused with `0A000`.
- **Abort paths:** see [architecture §8.2](../architecture.md); any abort found by fuzzing fails
  the build.

## 7. Logs, errors and the operator

- Literals are redacted from logged SQL, from error DETAIL (`Key (email)=(…)`), from
  `auto_explain` filters, and from panic and `Debug` output of rows. A check fails when operator
  logs contain fields marked as row data.
- Internal errors map to `XX000` with no `db_id`, bucket, key bytes or node topology. A
  group-commit failure never reports another tenant's transaction.
- Break-glass is two-person and time-boxed, recorded before access is granted. A minimal access
  audit (who unwrapped which database's key, from CloudTrail plus break-glass records) is v1; the
  hash-chained audit log (FR-S6) stays v1.x and anchors its head in an Object Lock compliance
  object or the customer's sink.

## 8. Supply chain and residency

- `cargo deny`; `cargo vet` for unsafe-heavy and C dependencies (foyer, aws-lc, pg_query,
  zstd); an SBOM; reproducible, signed builds; pinned git SHAs for `pgprox-*`.
- **One crypto module** (OQ-42, NFR-X8): aws-lc-rs, reached through `pscale-crypto` (and by the
  reused `pgprox-tls` and `pgprox-auth`, on the same build). KMS and ACM Private CA are called by
  a small SigV4 client signed through it, not the AWS SDK. Every
  algorithm in §3 is FIPS-approved and runs there; `ring`, OpenSSL, BoringSSL and RustCrypto
  primitives are refused in every manifest and in `Cargo.lock` by `check-rust.py`. CRC32C and
  filter hashes detect accidents only and never decide trust. The FIPS build (NFR-X4) is
  `--features fips` with the rustls FIPS provider and AWS FIPS endpoints; the node refuses to
  serve if `fips()` is false.
- The consensus core and log engine are pscale's own (OQ-10), so log records are encrypted by
  `pscale-crypto` above the engine, and no second crypto module comes in with them.
- `pg_query`'s long-term exit is a pure-Rust parser; until then it runs on large-stack threads
  and is fuzzed.
- Residency (NFR-X7) covers the KMS region, log and metric sinks, support tooling and v2 DR, not
  only the S3 bucket.
- Defaults: TLS 1.3 only in production; an empty allowlist means allow-all and is stated and
  tested; cross-tenant timing, cache and length channels in pooled cells are a documented,
  accepted residual.

## 9. What would reopen this

- A key broker becomes necessary if a customer needs a radius smaller than a cell without a
  dedicated cell (OQ-32).
- AES-GCM-SIV replaces derived-key GCM if any path is found that cannot derive a unique nonce
  (OQ-31).
