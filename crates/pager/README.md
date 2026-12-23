# pscale-pager

Files in memory whose pages are fetched when they are first touched (decision OQ-72). `pscale-search`
reads the segments of an index so: a search then takes the memory of what it uses, not of the whole index.

- `Pager`: the process's `userfaultfd` and the thread that hears of its faults. It starts fetches and waits for none.
- `Group`: the spaces of one database, with a budget of pages, which can be closed when a key is revoked.
- `Space`: the slice. A page of it is 64 KiB. Pages may be pinned, announced ahead, or come at the first touch.
- `Source`, `Fill`: where pages come from. The crate knows nothing of packs, caches or keys.
- `Watch`: one search over some spaces. A page that could not be had is answered with zeros, and `check` says so.

Linux only: elsewhere, or where a container forbids `userfaultfd`, `Pager::get` fails and files are read whole.

Spec: [M10 paged reads](../../docs/milestones/M10/paged/SPEC.md). Benchmarks: `cargo bench -p pscale-pager`.
