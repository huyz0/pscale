# pscale-gateway: notes for agents

- A behaviour is what Postgres does: add the statements to `tests/oracle/*.txt`, record them, see
  the replay fail, then change the code. A difference kept needs a row in `differences.toml`.
- The order in a write is table lock, view, catalog at the view, rows: `run.rs` plans again if the
  catalog moved. A lock taken after the view can miss an index.
- Every index entry changes with its row, under the row's lock, in `dml.rs` alone.
- Whatever waits goes through `Stop::unless`, and whatever computes long through `step` with its
  `long`, or a cancel, a timeout and the other sessions of the thread wait for it.
- A view stays readable after its statement only while something pins it: a portal does through
  `Kept`; do not keep a `View` elsewhere.
- Plan-time errors must come before `RowDescription`: `run.start()` raises them.
- A new setting gets a line in `guc/table.rs` (it acts) or `guc/planner.tsv` (it does not); one that
  would have to act is refused, not ignored.
- `tests/regress/floors.tsv` only rises.
