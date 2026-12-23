# pscale-search: notes for agents

- The only crate that may name a crate of lucene-rust (`scripts/check-rust.py`).
- A pack's id must come from a logged random base: its keys derive from it, so different bytes never
  go under one id. A retry sends the same bytes; a new seal takes the next number.
- A fold never waits for an index: an edit that cannot take a seal leaves the index behind.
- An index that is behind takes no later commit. It is reopened from the set and given every
  commit after `Index::reached`, in order.
- Changing what `IndexSet` or a pack encodes to changes its format
  number and the golden bytes in `tests/`.
- Plaintext of a segment lives only in spans (`Room::span`), a block being decrypted too. Memory is
  held before it is allocated, and all of an open's before its first request.
- No clock, thread or randomness: ids and times are the caller's.
