# M2 part: the object-store client and the block cache

Part of [M2](../SPEC.md); owns AC-40..59. Design: [cache and blob](../../../design/cache-and-blob.md).

## Serves

- OQ-34 and NFR-E5 (per-node request budgets), OQ-46 (the client's retry, hedging and
  conditional-write policy), NFR-L3 (cold reads hedged at p95).
- OQ-19 and NFR-O9 (warming, and a cache that survives restarts), OQ-45 (the cache itself).
- OQ-42 (one crypto module: the S3 and GCS clients sign and speak TLS through aws-lc-rs only).
- OQ-47 (S3 and GCS behind one backend-neutral client).

## Delta

- New crate `pscale-blob` (layer 1): `Transport` (one attempt), `Blob` (budget, meter, timeout,
  retry, hedging, read-back of ambiguous conditional writes), `MemStore` (the S3 fake with
  seeded faults), `StoreTransport` over `object_store` (`aws-core`, `gcp-base` and `aws-lc-rs`,
  pinned to an upstream commit until a release builds without `aws-base`) built by `S3Config`
  or `GcsConfig`, the opaque `Version` (S3 ETag, GCS generation), `pscale_blob::conformance`, and
  `VirtualTime` with `block_on` for deterministic async tests.
- New crate `pscale-cache` (layer 1): S3-FIFO RAM tier with a `Meta` pool, NVMe region log on a
  `BlockDevice`, singleflight, `CachedObject` (the handle the SST reader's `RangeRead` wraps) and
  warming. Replaces foyer in the architecture (OQ-45).
- Changed: the `ObjectStore` seam of the test strategy lives in `pscale-blob` as `Transport`;
  PUTs carry CRC64-NVME rather than CRC32C (storage format §3).
- Not here: device I/O off the calling task (io_uring, `O_DIRECT`), per-database residency
  accounting, BYOK revocation of cached entries, resolving heat hints to block ranges (the SST
  reader's job), KMS and CA clients.

## Acceptance criteria

- AC-40: Under seeded 503s and 500s, the blob meter's attempts per kind equal what the fake
  served, and bytes read equal bytes returned.
- AC-41: The fake, the `object_store` adapter, RustFS 1.0.1 and the GCS client against
  `scripts/gcs-emulator.py` pass `pscale_blob::conformance` (conditional create and CAS, a CAS
  on a missing key as 412 on both backends, missing keys, ranges and suffixes, 416, delete, a
  16-way create race, LIST order and start-after); a store that ignores conditions, ranges and
  prefixes fails every case.
- AC-42: Transient failures and 409 are retried, at most 4 attempts with backoff; 404, 412 and
  416 are not retried; an attempt past its timeout counts as a timeout.
- AC-43: A conditional PUT whose response is lost succeeds after exactly one read-back GET; a
  rival's write in between, or any other failure after an ambiguous attempt, yields
  `Ambiguous`, never 412 or another definite error; a 409 is never taken as success.
- AC-44: With OQ-34's shape, no sliding second exceeds 1.1× the ceiling, even after idling;
  the rate falls to the mean after the burst window, background never takes the reserve and
  trickles at half the mean below it, and refused foreground work never reaches the store.
- AC-45: With a 2% tail at 25× latency, hedging brings the p99 of 2,000 GETs from 500 ms to
  ≤ 60 ms with hedges ≤ 5% of GETs + 1, each metered.
- AC-46: No crypto implementation but aws-lc-rs is compiled into `pscale-blob`.
- AC-47: A RAM or NVMe hit makes 0 requests; a miss makes 1 GET; 16 concurrent readers of one
  missing block make 1 GET.
- AC-48: A `Scan` pass of 10× RAM evicts nothing from RAM; a `Data` flood never evicts `Meta` (since OQ-111 without a part of its own: what is read again and again);
  a hot set that fits keeps ≥ 90% hits through a one-pass stream of 10× RAM.
- AC-49: After reopening the device, every sealed entry is a hit with 0 GETs; entries of an
  unsealed region are refetched.
- AC-50: A flipped bit in an NVMe entry, or a damaged trailer, is never served: the entry or
  region is dropped and refetched; a device write error stops NVMe admission, reads continue.
- AC-51: RAM bytes never exceed their pools; NVMe never holds more than its regions; an entry
  larger than a region is served uncached.
- AC-52: Warming N ranges, R resident, makes N − R GETs at background priority, stops at its
  byte cap, and each warmed range then reads with 0 requests.
- AC-53: `pscale-blob` and `pscale-cache` hold the 95% line floor in the gate.
- AC-54: A decoded read decodes a block once: RAM keeps only the decoded form, NVMe only the
  raw one, and a decoded hit calls neither the verifier nor the decoder; a decode error is the
  read's and caches nothing on either tier, and an NVMe entry the decoder refuses is dropped
  and fetched again. A coalesced read of N blocks, R resident in either form, makes one
  GET when R < N and none when R = N, and leaves each block its own entry on both tiers; a
  block past the object's end is 416 and a span over `MAX_COALESCED_SPAN` is refused, both
  before any admission.

## Test plan

| AC | Tests | Wrong behaviour caught |
|---|---|---|
| 40 | `the_meter_matches_what_the_store_served_under_random_faults` | a retry or hedge not metered |
| 41 | `the_fake_passes_every_case`, `the_adapter_over_object_stores_memory_store_passes_conformance`, `real_endpoint_passes_conformance_and_the_client_meters_it`, `gcs_endpoint_passes_conformance_and_the_client_meters_it`, `a_cas_on_a_missing_object_is_412_whatever_the_backend_answers`, `versions_are_etags_or_generations_as_the_backend_names_them`, `a_careless_store_fails_every_case` | the fake or the adapter drifting from S3 or GCS; a CAS sent with the wrong version kind; a suite that cannot fail |
| 42 | `transient_failures_are_retried_and_every_attempt_is_metered`, `permanent_errors_are_not_retried`, `a_slow_attempt_times_out`, `statuses_map_to_what_a_retry_can_fix` | retry storms; a 404 retried; a hung attempt |
| 43 | `a_lost_create_is_recognised_as_our_own`, `a_lost_cas_is_recognised_and_a_rivals_write_is_not`, `retries_running_out_after_an_ambiguous_attempt_leave_a_conditional_write_unknown`, `no_failure_after_an_ambiguous_attempt_is_reported_as_definite`, `a_conflict_is_retried_never_taken_as_success` | a lost manifest CAS reported as failure or as refused, or a rival's reported as ours |
| 44 | `the_ceiling_holds_every_second_and_the_burst_ends_at_the_mean`, `no_sliding_second_takes_more_than_the_ceiling_plus_the_peak_depth_even_after_idling`, `background_keeps_off_the_reserve_and_still_trickles`, `foreground_is_refused_after_its_wait_bound`, `the_budget_refuses_foreground_work_past_its_wait` | a budget that leaks, starves queries or stalls warming |
| 45 | `hedging_cuts_the_tail_within_its_share`, `hedges_are_capped_at_their_share` | unbounded hedging; hedges not metered |
| 46 | `scripts/tree-checks.sh` (check-rust's crypto rule) | `ring` or `md-5` compiled in |
| 47 | `a_miss_is_one_get_and_hits_are_none`, `concurrent_misses_of_one_block_share_one_get`, `a_fetch_every_reader_dropped_leaves_nothing_behind`, `a_query_never_joins_a_warming_fetch_but_warming_joins_a_query` | a hit that still GETs; a thundering herd; fetches leaked by cancelled readers; a query stuck behind warming |
| 48 | `a_scan_never_enters_ram`, `a_data_flood_never_evicts_metadata`, `a_hot_set_survives_a_one_pass_stream_ten_times_ram` | scans or one-hit blocks flushing the working set |
| 49 | `a_restart_keeps_every_sealed_block`, `a_restart_without_a_seal_loses_only_the_open_region`, `sealed_regions_survive_a_restart_and_the_open_one_does_not` | a cold fleet after a deploy; half-written regions served |
| 50 | `a_flipped_bit_is_never_served`, `a_corrupt_block_is_refetched_never_served`, `a_joiner_runs_its_own_verifier_and_warming_runs_one_too`, `a_torn_trailer_drops_its_region_on_reopen`, `a_device_write_error_stops_admission_and_reads_go_on` | corrupt bytes served; a dying disk taking reads down |
| 51 | `hits_return_the_bytes_and_capacity_is_never_exceeded`, `the_oldest_region_is_reclaimed_whole_when_the_device_is_full`, `a_range_larger_than_a_region_is_served_uncached` | unbounded memory or disk |
| 52 | `warming_fetches_only_what_is_missing_and_stops_at_its_cap` | warming that re-fetches, evicts itself or runs at foreground priority |
| 53 | `scripts/gate.sh` | untested code |
| 54 | `a_decoded_read_decodes_once_keeps_ram_decoded_and_nvme_raw`, `a_decode_error_is_the_reads_and_nothing_decoded_is_kept`, `a_coalesced_range_is_one_get_and_each_block_its_own_entry`, `a_coalesced_block_failing_its_verifier_is_refused`, `an_nvme_entry_the_decoder_refuses_is_dropped_and_fetched_again`, `a_coalesced_read_past_the_end_or_too_long_is_refused_before_admitting`, `raw_and_decoded_readers_never_share_a_fetch` | every warm SST read paying CRC and LZ4 again; RAM holding both forms; a scan costing one GET per block |

## Request budget

| Operation | GET | PUT | LIST | Depth |
|---|---|---|---|---|
| cache hit (RAM or NVMe) | 0 | 0 | 0 | 0 |
| cache miss, any number of concurrent readers | 1 | 0 | 0 | 1 |
| `read_suffix` with the length unknown | 1 | 0 | 0 | 1 |
| conditional PUT, response lost, then 412 | +1 | ≤ 4 | 0 | ≤ 5 |
| hedged GET | +1, ≤ 5% of GETs | 0 | 0 | 1 |
| retry | +1 per attempt, ≤ 3 | | | |
| warming N ranges, R resident | N − R, background | 0 | 0 | ⌈(N − R) / concurrency⌉ |

## Performance budget

Hot paths, each in a crate's `benches/` with time and allocations per operation (divan):

- `cache/ram_hit_32k`: the read every warm block takes. Target: no allocation and no copy, and
  no slower than a Postgres shared-buffer hit (hash lookup and pin, about 0.1 µs `[mem]`).
- `cache/decoded_ram_hit_32k`: the read an SST point lookup takes once its filter, index and
  data sections are decoded: the same target as `ram_hit_32k`. It is what lets a warm point read
  meet Postgres's shared-buffer index probe (about 4.9 µs measured on the SST track's box),
  where re-checking and decompressing every section cost 16.7 µs.
- `cache/nvme_hit_32k`: lookup, one read, CRC32C and key check. Target: no slower per byte than
  Postgres reading four 8 KiB pages from the OS page cache.
- `blob/get_32k`, `blob/get_32k_no_hedge`: the client's own cost per request over the fake,
  which must stay negligible next to an S3 round trip (≥ 10 ms).
- Postgres 17 is not installed in the build container; the PR states the comparison as
  provisional, from published figures, until M3's benchmark host measures both.

## Risks

- Device I/O runs inline on the calling task: a slow disk stalls that task. Revealed by the
  M3 profile; fixed by moving device calls to `pscale-sim`'s `Pool`.
- The NVMe write buffer's flush and a region's seal (`sync`) run under the tier's lock, so
  one sync stalls every NVMe lookup. Revealed by the same profile; fixed by swapping the buffer
  out and writing after the lock is released.
- A device hit reads into a fresh zeroed buffer: one allocation and one memset per hit, until
  pooled buffers come with the I/O pool.
- RustFS may answer differently from S3: M5 runs the same suite on S3.
- The GCS emulator is ours, written from Google's documentation: a real GCS run replaces it
  when an account exists (`scripts/gcs.sh` with `PSCALE_GCS_BUCKET`).
- The OS page cache doubles RAM use for NVMe entries until `O_DIRECT`.
- `object_store` pinned to a git commit: dropped at the next release (OQ-46 says when).

## Tasks

- M2.40: `pscale-blob`, this spec, OQ-45, OQ-46 and the design note.
- M2.41: `pscale-cache`.
- M2.42: the RustFS run (`scripts/rustfs.sh`), VERIFIED.md.
- M2.43: decoded RAM entries and coalesced decoded reads, for the SST reader.
- M2.44: GCS as a second backend (OQ-47): `GcsConfig`, `Version`, the 412 contract,
  `scripts/gcs.sh` and its emulator.
