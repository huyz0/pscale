# pscale-search

Vector and full-text indexes over transactional rows (decisions OQ-63, OQ-64 and OQ-72). An index is
derived from the rows: it can be dropped and built again, and a search that cannot use it scans.

- `pack`: the object that holds what one fold, or one merge, wrote for any number of indexes. Each
  segment is cut in 64 KiB blocks, sealed under its database's key as an SST's sections are.
- `set::IndexSet`: which segments each index of a bucket has, and in what state it is. The
  bucket's manifest will carry it. Its edits are pure.

Not here yet: reading segments back, the index over `lucene-mvcc`, and calls from the commit path.

Design: [search](../../docs/design/search.md); spec [M10 storage](../../docs/milestones/M10/storage/SPEC.md).
