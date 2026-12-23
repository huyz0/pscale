# pscale-search

Vector and full-text indexes over transactional rows (decisions OQ-63, OQ-64 and OQ-72). An index is
derived from the rows: it can be dropped and built again, and a search that cannot use it scans.

- `pack`: the object that holds what one fold, or one merge, wrote for any number of indexes. Each
  segment is cut in 64 KiB blocks, sealed under its database's key as an SST's sections are.
- `set::IndexSet`: which segments each index of a bucket has, and in what state it is. The
  bucket's manifest will carry it. Its edits are pure.

- `open::open`: segments read whole, in one round, checked and decrypted into locked memory.
- `directory::PackDirectory`: a segment's files there, as the directory lucene-rust reads and writes. A
  file being written grows in pieces, which are then copied into one span: lucene-rust reads a file as
  one slice.
- `memory`: `Memory`, a database's budget, and `Room`, where its files may go until it is revoked.
- `index::SearchIndex`: one bucket's part of an index on one instance, over `lucene-mvcc`: it applies commits,
  ends windows of the log, seals and merges them into packs, takes over what the set brings, and
  answers as of a timestamp. One that missed anything drops all it has and refuses until it is opened again.
- `index::Build`: the rows from before an index, written as segments while commits go on.

Not here yet: calls from the commit path.

Design: [search](../../docs/design/search.md); spec [M10 storage](../../docs/milestones/M10/storage/SPEC.md).
