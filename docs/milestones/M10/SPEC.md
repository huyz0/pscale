# M10: vector and full-text search

**Design:** [search](../../design/search.md); decisions OQ-63, OQ-64 and OQ-72. Exit: the checks of its §7: the
oracle over random histories, Postgres 17's and pgvector's tests, recall, speed against Postgres 17
and pgvector, and an idle database that makes no request.

M10 was planned after M6. Its first part starts early, by Huy's word (2026-12-22): it is a new crate that
needs only layers 0 to 2. What changes the commit path waited until M3's writes and M4's spread
databases, which change the same code, had merged. Each part has its own spec, with every section and
the size caps of a milestone spec, and owns an AC range so ids never collide: **Storage** AC-1..29,
**Paged reads** AC-30..49, **Commits** (the applier, folds, leaders and replicas) AC-50..79, **Vectors in
SQL** AC-80..99, **Text in SQL** (types, dictionaries, `gin`, `bm25`) AC-100..119, **Columns in search indexes** (conditions, aggregates and sorting over a search) AC-120..139. A part adds its row below when
its spec is written.

**Paged reads** makes an index usable without all of it in memory. OQ-72 lists what it owes; nothing is stored
for good before the commits part, so it may still change the pack format.

## Parts

| Part | Track | Crates |
|---|---|---|
| [storage](storage/SPEC.md) | Index segments in the object store: written, read whole, merged, reopened (OQ-72) | `pscale-search`, `pscale-cache`, `pscale-sst` |
| [paged reads](paged/SPEC.md) | An open index holds what every call needs, and pages in what searches read (OQ-72) | `pscale-search`, `pscale-cache`, lucene-rust |
| [commits](commits/SPEC.md) | The store feeds the indexes: commits, folds, builds, leader changes (OQ-78) | `pscale-bucket`, `pscale-fold`, `pscale-txn`, `pscale-store`, `pscale-search` |
| [vectors](vectors/SPEC.md) | `vector`, pgvector's operators, `CREATE INDEX ... USING hnsw`, nearest rows (OQ-82) | `pscale-exec`, `pscale-sql`, `pscale-catalog`, `pscale-gateway`, `pscale-node`, `pscale-search`, `pscale-fold`, `pscale-store`, lucene-rust |
| [text](text/SPEC.md) | `tsvector`, `tsquery`, Postgres's parser and dictionaries, `USING gin`, `USING bm25` (OQ-93) | `pscale-text`, `pscale-exec`, `pscale-sql`, `pscale-catalog`, `pscale-gateway`, `pscale-search`, lucene-rust |
| [columns](columns/SPEC.md) | `INCLUDE` on search indexes: conditions, counts, groups and sorts over a search without its rows (OQ-98) | `pscale-search`, `pscale-catalog`, `pscale-sql`, `pscale-exec`, `pscale-gateway` |
