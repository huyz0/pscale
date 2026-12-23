# pscale-pager: notes for agents

- A failure is noted before its zeros go in, and cleared after they are out, under the group's lock. Any other order lets a
  search return rows made of zeros.
- The pager's thread takes the group's lock too: under it, one page is copied or `BATCH` moved (more only as a search begins after a failure).
  Nothing may touch a space's bytes under it unless the page is there. Sources are called without it.
- That thread never waits for a fetch or a reader, and never ends: a source's panics are caught.
- A page leaves by `Region::take`, to the region's own exit. A place that the kernel chooses loses the registration of
  regions without pages. `mremap` unlocks the whole mapping, so the page is made one of its own first.
- `Space::bytes` is unsafe: bytes can turn into zeros under a reader. Its contract is what lucene-rust has to keep.
- Other `unsafe` is in `sys.rs`; Miri cannot run it. The tests have real faults: after a change of `state.rs` run them some twenty times.
