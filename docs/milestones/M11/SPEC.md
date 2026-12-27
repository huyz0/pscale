# M11: auto-tuning

**Design:** [auto-tuning](../../design/auto-tuning.md); decisions OQ-94 to OQ-96, OQ-110 to OQ-113. Exit: the checks of its §8: never more
than 5% worse than the fixed defaults, at least 80% of the gain of indexes made by hand, no bad index kept, and
an idle database that makes no request but one merge for each lot of rows it wrote.

The defects that the design's §2 lists are fixed since 2026-12-25 ([M2 upkeep](../M2/upkeep/SPEC.md),
[M3 memory](../M3/memory/SPEC.md)). Each part below has its own spec, with every section and the size caps of a
milestone spec, and owns an AC range so ids never collide: **Merging** AC-600..619, **Suggestions** AC-620..639, **Memory** AC-640..659,
**Indexes** AC-660..689. A part adds its row when its spec is written.

## Parts

| Part | Track | Crates |
|---|---|---|
| [merging](merging/SPEC.md) | Reads go around stretches of deleted rows, and merges start for what reads waste (OQ-95, OQ-110) | `pscale-bucket`, `pscale-txn`, `pscale-store`, `pscale-fold` |
| [memory](memory/SPEC.md) | Blocks and what finds them share all of the cache (OQ-95, OQ-111) | `pscale-cache`, `pscale-node` |
| [suggestions](suggestions/SPEC.md) | Scans say what an index would have saved them, and a view lists the indexes that would have paid (FR-O7, OQ-96, OQ-112) | `pscale-exec`, `pscale-sql`, `pscale-gateway`, `pscale-syscat` |
| [online](online/SPEC.md) | An index is built while others write (FR-D4, OQ-113) | `pscale-catalog`, `pscale-gateway` |
