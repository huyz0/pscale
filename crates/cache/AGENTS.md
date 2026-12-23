# pscale-cache: notes for agents

- A hit makes no request; a miss makes exactly one GET, shared by every concurrent reader of
  the same range. A test asserts the count against `MemStore::served` for any change to the read
  path.
- Nothing on NVMe is served before its header CRC, body CRC and full key match. A mismatch is a
  miss and drops the entry; never "repair" bytes in place.
- The NVMe format (`nvme/format.rs`) and `BlockKey::hash64` are on disk: changing either orphans
  every cached entry. Bump the format version, and keep the hash's seed.
- No background task: flushes, seals and reclaims run on the inserting call, so the simulator
  sees every device write in seed order. A device write error disables admission for the life
  of the process.
- Bounded: RAM charges `ENTRY_OVERHEAD` per entry on top of its bytes; warming stops at its cap.
- No `HashMap`: the tables are `hashbrown::HashTable` with the keys' own fixed hash.
- Decoded plaintext lives only in managed pages (`pages/`): decoders write into the `PageSink`,
  never the heap; a decoded insert checks its revocation ticket under the shard lock. Spans are
  zeroed when dropped.
