# pscale-search

Vector and full-text indexes over transactional rows (decisions OQ-63, OQ-64 and OQ-72). An index is
derived from the rows: it can be dropped and built again, and a search that cannot use it scans.

- `pack`: the object that holds what one fold, or one merge, wrote for any number of indexes. Each
  segment is cut in 64 KiB blocks, sealed under its database's key as an SST's sections are. A large
  one begins with its *head*: what stays in memory while the rest is read a page at a time.
- `set::IndexSet`: which segments each index of a bucket has, and in what state it is. The
  bucket's manifest carries it. Its edits are pure.

- `open::open`: segments read whole, in one round, checked and decrypted into locked memory.
  `open::open_paged` reads the heads alone. `open::keep` puts what this node wrote on NVMe, for both.
- `paged::Pages`: the pages that a database's searches have in memory, and where they come from: NVMe, then
  the store. A search over them is worth something only once its `Watch` has said that all could be read.
- `directory::PackDirectory`: a segment's files there, as the directory lucene-rust reads and writes. A
  file being written grows in pieces, which are then copied into one span: lucene-rust reads a file as
  one slice.
- `memory`: `Memory`, a database's budget, and `Room`, where its files may go until it is revoked.
- `index::SearchIndex`: one bucket's part of an index on one instance, over `lucene-mvcc`: it applies commits,
  ends windows of the log, seals and merges them into packs, takes over what the set brings, and
  answers as of a timestamp. One that missed anything drops all it has and refuses until it is opened again.
- `index::Build`: the rows from before an index, written as segments while commits go on.

  Given `Pages`, it searches the large segments by page, also those it wrote itself once the set has them.

- `service::Service`: a node's indexes. It opens one at its first search, or for a build or a merge, hands it
  what was committed, and closes it when nobody searches. To a bucket's folder it is the `Indexes` that
  gives the seals of a fold, and the work between folds: building, merging, catching up and dropping.
  What there is to be is handed over (OQ-82), and `Meanings` says how a definition is read.

- `vectors`: what SQL's vector indexes are made of, and the search for the keys of the nearest rows, a
  transaction's own writes among them. The gateway looks the rows up and the executor sorts them.

Not here yet: text.

Design: [search](../../docs/design/search.md); spec M10 [storage](../../docs/milestones/M10/storage/SPEC.md),
[paged reads](../../docs/milestones/M10/paged/SPEC.md) and [commits](../../docs/milestones/M10/commits/SPEC.md).
