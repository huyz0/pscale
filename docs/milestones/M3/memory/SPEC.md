# M3 part: one sum for the memory of all queries

Part of [M3](../SPEC.md); owns AC-500..509.

## Serves

NFR-T1 (a busy neighbour takes nothing it must not), OQ-53 (reserve, or fail with `53200`), OQ-95 (the decision), and the invariant "bounded memory in one shared
process".

## Delta

Each session had two budgets of `--query-memory` (256 MB), and nothing added them up: 100 sessions could take 50 GB, and the kernel
would have ended the process, with all databases in it.

- `pscale-exec`: `memory::Pool`, a fixed number of bytes, and a `Share` of it for each database, from which budgets come. A budget takes bytes from the
  pool before an operator gets them, a quarter more than it has at a time, and gives back what it no longer needs. Up to 64 KB it keeps
  until its session waits for its client, so that a query that keeps a little for each batch or outer row doesn't write each time what all cores share.
- `pscale-gateway`: a session's budgets come from its database's share: that of its queries, that for reading literals, and a third, of `session_memory`, for the rows that scrolling cursors
  keep and those of a `FETCH` that go out by and by. These counted against the 64 MB of prepared statements before.
- A search by an index over vectors or words that lacks memory fails with `53200` if it is the pool's. The slower way, a scan, is for a query that is too large for its own limit.
- `--all-query-memory`, 1024 MB by default. A database holds at most four times what it leaves in the pool: four fifths while it is alone, 44% each if two want
  all they can get. Those that come one after the other, each to take all it can, get 80%, 16%, 3.2%, 0.64%.

Not covered: what a session's prepared statements, savepoints and settings of its own making take (up to `session_memory`, 64 MB each: with 100 sessions 6.4 GB, if clients mean harm). They don't come
from the pool, since a session must be able to say `COMMIT` while queries use all of it. One `COMMIT` can fail for others' queries: that after `DECLARE .. WITH HOLD`, which first reads
the cursor's rows; without memory for them it answers `53200` and rolls back. Nor what the executor holds without reserving it: the batches in flight.

## Acceptance criteria

- AC-500: Whatever threads do, budgets hold no more than the pool has, no reservation has bytes that the pool didn't give, and all come back. A query the pool
  can't serve fails with `53200` and a message that names the pool; it keeps what it had, and the session goes on.
- AC-501: One database gets four fifths of the pool at most, by however many queries, and the next gets as large a part of what is left.
- AC-502: A query that grows by a million rows goes to the pool less than 60 times, and holds at most a quarter more than it uses, or 8 KB, while it grows. One that fills and
  empties again and again within 64 KB doesn't go there at all, and a session that waits for its client holds what its cursors use and nothing for more.
- AC-503: Through the server, a query fails alone if another session's cursor holds what it needs, small queries and `COMMIT` go on, and it works once the cursor is closed. When the sessions of one database hold all it may
  have, by the rows of scrolling cursors, a query in another works.
- AC-504: Queries take no longer than before, beyond the noise. Every planted fault in the pool fails a test, or has its reason.

## Test plan

AC-503 first: it passes the query on main. AC-500 by eight threads on four budgets of a pool too small for them, with the sums looked at after each step; a
budget that lowers its count without looking again is the fault to plant. Which thread goes first is a matter of a few nanoseconds there, so `model/QueryPool.tla` tries every order, and one
test puts a reservation at the worst place.

## Performance budget

A reservation is one atomic add as before, and one load. The pool, which all cores share, is written when a query
starts to keep rows, when it has grown by a quarter, and when it is done: two writes for a small sort.

## Request budget

None: no request to the object store.

## Risks

- *The sum is reached by many small queries,* and all fail at once. Before it was the process that did. Queries that wait for memory instead would hold
  their locks meanwhile, so they don't.
- *Many large databases on one node.* The fourth in turn gets 6.5 MB of 1 GB, until another ends a query. OQ-95 says when to look again.
- *1024 MB is wrong for the machine.* It is a flag, as the other sizes are, until one setting shares out all memory (OQ-95, M11).

## Tasks

M3.250 the pool, its use and the flag (AC-500 to AC-504).
