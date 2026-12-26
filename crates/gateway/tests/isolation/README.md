# Postgres 17 isolation specs

`specs/` holds files copied unchanged from the PostgreSQL 17.12 source, directory
`src/test/isolation/specs/`; `out/` what a Postgres 17.12 answered to them through
`../support/spec.rs`. Our own are `lock-table`, `matview-first-rows`, `matview-many-rows`,
`merge-stronger-lock`, `net-key-update`, `several-keys-update`,
`upsert-free-key`, `upsert-unique-read` and those whose names begin with `keys-` or `parts-`. The
last are Postgres's specs about partitions for `HASH`, whose first lines name them, and `parts-attached`, `parts-comes-to` and `parts-defined`.
`../isolation.rs` runs every permutation of them on the server. Those that end with `-plain` are Postgres's less what
is refused here or has no order of its own, as their first line says.

Not run, by the first thing the server refuses in each (`PSCALE_SPECS=<dir> cargo test -p
pscale-gateway --test isolation sort -- --ignored --nocapture` tells it again):

- a statement not named in the error: `alter-table-3`, `async-notify`, `cluster-conflict`,
  `cluster-conflict-partition`, `create-trigger`, `ddl-dependency-locking`, `deadlock-parallel`,
  `drop-owned-grant`, `eval-plan-qual-dropped-column`, `eval-plan-qual-rowtype-alter`,
  `eval-plan-qual-trigger`, `horizons`, `insert-conflict-specconflict`, `intra-grant-inplace`,
  `intra-grant-inplace-db`, `multiple-cic`, `pub-concurrent-drop`, `read-write-unique-3`,
  `reindex-concurrently`, `reindex-schema`, `ri-trigger`, `rowtypes-alter`, `stats`,
  `subxid-overflow`, `temp-schema-cleanup`, `truncate-conflict`, `type-ddl-locking`,
  `vacuum-conflict`
- PARTITION: `detach-partition-concurrently-1`, `detach-partition-concurrently-2`,
  `detach-partition-concurrently-3`, `detach-partition-concurrently-4`, `fk-partitioned-1`,
  `fk-partitioned-2`, `fk-snapshot`, `insert-conflict-do-update-4`,
  `partition-concurrent-attach`,
  `partition-drop-index-locking`, `partition-key-update-1`, `partition-key-update-2`,
  `partition-key-update-3`, `partition-key-update-4`, `tuplelock-partition`,
  `vacuum-concurrent-drop`, `vacuum-skip-locked`
- ALTER TABLE: `alter-table-1`, `alter-table-2`, `index-only-scan`, `inplace-inval`,
  `multiple-row-versions`, `plpgsql-toast`
- FOREIGN KEY: `fk-contention`, `fk-deadlock`, `fk-deadlock2`, `propagate-lock-delete`,
  `update-locked-tuple`
- a table without columns: `deadlock-hard`, `deadlock-simple`, `deadlock-soft`, `deadlock-soft-2`,
  `lock-nowait`
- function pg_advisory_lock: `lock-committed-update`, `lock-update-delete`, `nowait-4`,
  `skip-locked-4`, `tuplelock-update`
- `ALTER TABLE ... SET`: `serializable-parallel-2`, `serializable-parallel-3`,
  `vacuum-no-cleanup-lock`
- INCLUDE: `insert-conflict-do-nothing-2`, `insert-conflict-do-update-2`,
  `lock-committed-keyupdate`, `lock-update-traversal`
- two-phase commit: `prepared-transactions`, `prepared-transactions-cic`
- CREATE VIEW: `eval-plan-qual-resjunk`
- INHERITS: `alter-table-4`
- PREPARE: `nowait-5`
- a generated column: `eval-plan-qual`
- a partial index: `partial-index`
- a temporary table: `inherit-temp`
- a system catalog: `drop-index-concurrently-1`
- the access method gin: `predicate-gin`
- the access method hash: `predicate-hash`
- the setting "allow_in_place_tablespaces": `tablespace-dependency-locking`
- the setting "allow_system_table_mods": `reindex-concurrently-toast`
- the setting "debug_parallel_query": `serializable-parallel`
- this column type: `predicate-gist`

`timeouts` runs, and its four permutations that begin with a `SELECT` differ: a read takes no lock on its
table, so `LOCK TABLE` does not wait for it (OQ-90). `lock-table` is the same with a lock in place of the read.

`read-only-anomaly-3` runs and differs: `SERIALIZABLE READ ONLY DEFERRABLE` does not wait for a safe
snapshot here, it is checked as any serializable transaction is.

Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group.
Portions Copyright (c) 1994, The Regents of the University of California.

Permission to use, copy, modify, and distribute this software and its documentation for any
purpose, without fee, and without a written agreement is hereby granted, provided that the above
copyright notice and this paragraph and the following two paragraphs appear in all copies.

IN NO EVENT SHALL THE UNIVERSITY OF CALIFORNIA BE LIABLE TO ANY PARTY FOR DIRECT, INDIRECT,
SPECIAL, INCIDENTAL, OR CONSEQUENTIAL DAMAGES, INCLUDING LOST PROFITS, ARISING OUT OF THE USE OF
THIS SOFTWARE AND ITS DOCUMENTATION, EVEN IF THE UNIVERSITY OF CALIFORNIA HAS BEEN ADVISED OF THE
POSSIBILITY OF SUCH DAMAGE.

THE UNIVERSITY OF CALIFORNIA SPECIFICALLY DISCLAIMS ANY WARRANTIES, INCLUDING, BUT NOT LIMITED
TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE. THE SOFTWARE
PROVIDED HEREUNDER IS ON AN "AS IS" BASIS, AND THE UNIVERSITY OF CALIFORNIA HAS NO OBLIGATIONS TO
PROVIDE MAINTENANCE, SUPPORT, UPDATES, ENHANCEMENTS, OR MODIFICATIONS.
