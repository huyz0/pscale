# M3 part: constraints, sequences, `ALTER TABLE` and views, evidence

Numbers were taken on a shared 4-core cloud host and are provisional.

## `CHECK` (M3.130)

- AC-450: `sessions_answer_as_postgres_does` in `crates/gateway/tests/oracle.rs` replays `checks.txt`, recorded from Postgres 17.12;
  the test of the same name in `crates/node/tests/cluster_spread.rs` does so with the tables in three groups;
  `a_check_and_the_row_have_one_random_value` in `crates/gateway/tests/writes.rs`.
- AC-451: `definitions_answer_as_postgres_does` in `crates/catalog/tests/ddl_oracle.rs`; `the_files_answer_as_postgres_does` in
  `crates/gateway/tests/regress.rs` with `constraints.sql`: 93 statements answer alike, 82 are refused (inheritance, `ALTER TABLE`,
  exclusion constraints, `COPY` and others), 142 depend on those; `the_text_means_the_same_whatever_becomes_of_the_table_and_the_session`
  in `crates/sql/src/utility/tests/checks.rs`; `checks_are_kept_in_the_order_of_their_names_until_the_table_goes` in `crates/catalog/tests/checks.rs`.
- AC-452: `scripts/server-vs-pg.sh 'checked_*' 1`, CPU time a transaction against Postgres 17.12, best of three:

| Workload | Postgres | pscale | ratio |
|---|---|---|---|
| `checked_insert_1` | 65.6 µs | 59.4 µs | 0.91 |
| `checked_insert_100` | 293 µs | 180 µs | 0.61 |
| `checked_update_1` | 98.0 µs | 72.0 µs | 0.73 |
| `checked_update_100` | 530 µs | 180 µs | 0.34 |

  A table without a `CHECK`: `PSCALE_SESSION_LOOP=insert:<n>` of `crates/gateway/benches/session.rs` under callgrind takes 53,606 instructions a
  statement, 53,550 before the change (0.1% more); `update_pk` 68,438 and 68,244 (0.3% more).
- Definitions at the same time: `others_definitions_do_not_disturb_one_that_makes_up_a_name` in `crates/catalog/tests/checks.rs`, seen failing with
  `XX001` when the catalog was read only once.

## Sequences, `serial` and identity columns (M3.132)

- AC-453: `sessions_answer_as_postgres_does` in `crates/gateway/tests/oracle.rs` replays `sequences.txt`, some 310 statements recorded from Postgres 17.12, and
  the test of the same name in `crates/node/tests/cluster_spread.rs` with the tables in three groups. One answers otherwise: the numbers that a failed `INSERT` took.
  `the_files_answer_as_postgres_does` in `crates/gateway/tests/regress.rs`: 203 statements of `sequence.sql` answer alike and 103 of
  `identity.sql`; the others need roles, temporary tables, `ALTER TABLE`, `COPY`, `MERGE`, views or the system catalogs.
  `sessions_at_once_get_numbers_of_their_own`, `a_change_keeps_others_waiting` and `an_undone_change_gives_back_what_memory_had` in `crates/catalog/tests/sequences.rs`;
  `no_leader_gives_a_number_again` in `crates/node/tests/cluster.rs`.
- AC-454: `few_numbers_cost_a_write` in `crates/catalog/tests/sequences.rs`: 330 calls change the log's row ten times.
  `values_take_the_numbers_of_all_rows_at_once` in `crates/exec/src/func/sequence_tests.rs`: rows written in an `INSERT` ask once for all their numbers.
  CPU time a transaction, microseconds, one client, both servers in one run (`scripts/server-vs-pg.sh`, this 4-core VM, provisional):

  | Statement | Postgres 17.12 | pscale | Ratio |
  |---|---|---|---|
  | `INSERT` of 1,000 rows, `serial` key | 2,350 | 1,150 | 0.49 |
  | of 100 rows | 373 | 280 | 0.75 |
  | of one row, `RETURNING id` | 53.8 | 59.4 | 1.10 |
  | of one row, no sequence | 50.0 | 50.0 | 1.00 |
  | `SELECT nextval(..)` | 23.5 | 25.2 | 1.07 |

  One row takes more than Postgres's: 6,400 instructions more than without a sequence, and each 32nd waits for the disk once more, where Postgres
  flushes that record with the transaction's own. To write it with the caller's commit is left for later: it holds only where both are in one group.
  Statements without a sequence, instructions each: `insert` 53,606 before and 53,899 after, `update_pk` 68,438 and 69,075.

## `DROP INDEX` (M3.136)

- AC-461: `sessions_answer_as_postgres_does` in `crates/gateway/tests/oracle.rs` replays `drops.txt`, recorded from Postgres 17.12.
  `who_commits_beside_a_dropped_index_is_in_some_order` in `crates/txn/tests/dropped_index.rs`: 4,000 random interleavings of up to six transactions and a drop, half of them as in a spread database.
  Those that commit read what they would have in some order. It fails without any one of: the locks moved, a read between the drop and its commit noted, the edge to who drops, the refusal of a read after it, the key read in a spread database.
  `a_drop_does_not_pass_who_read_the_index_and_is_prepared` in `crates/txn/tests/serial_dropped.rs`: a reader in doubt, and drops at each level.
  `a_snapshot_has_no_index_that_was_dropped_before_it` in `crates/gateway/tests/dropped_index.rs`: two sessions at one snapshot beside 300 drops, which found missed rows before the catalog waited.
  In a spread database a lookup by an index at SERIALIZABLE takes about 25 ns more of 300 for the key that a drop writes (provisional).
  `a_drop_hides_no_cycle` and `a_drop_waits_for_no_reader` in `crates/gateway/tests/dropped_index.rs`, `a_drop_hides_no_cycle_over_groups` in `crates/node/tests/cluster_dropped_index.rs`.

## Not built yet

- AC-455: NOT-RUN: not built yet, it comes with M3.133.
- AC-456: NOT-RUN: not built yet, it comes with M3.133.
- AC-457: NOT-RUN: not built yet, it comes with M3.134.
- AC-458: NOT-RUN: not built yet, it comes with M3.134.
- AC-459: NOT-RUN: not built yet, it comes with M3.135.
- AC-460: `expressions_are_written_back_as_postgres_does` in `crates/catalog/tests/shown.rs`: about 430 conditions and defaults of `oracle/shown.sql`,
  plain and pretty, against what Postgres 17.12 wrote. Four differ, each with its reason in the test, and mean the same.
  `a_deep_check_is_read_and_kept` in `crates/sql/tests/oracle.rs` writes chains of 3,000 to 5,000 operators back.
