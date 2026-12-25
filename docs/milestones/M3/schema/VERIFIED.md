# M3 part: constraints, sequences, `ALTER TABLE` and views, evidence

Numbers were taken on a shared 4-core cloud host and are provisional.

## `CHECK` (M3.130)

- AC-450: `sessions_answer_as_postgres_does` in `crates/gateway/tests/oracle.rs` replays `checks.txt`, recorded from Postgres 17.12; the test of the same name in `crates/node/tests/cluster_spread.rs` does so with the tables in three groups; `a_check_and_the_row_have_one_random_value` in `crates/gateway/tests/writes.rs`.
- AC-451: `definitions_answer_as_postgres_does` in `crates/catalog/tests/ddl_oracle.rs`; `the_files_answer_as_postgres_does` in `crates/gateway/tests/regress.rs` with `constraints.sql`: 93 statements answer alike, 82 are refused (inheritance, `ALTER TABLE`, exclusion constraints, `COPY` and others), 142 depend on those; `the_text_means_the_same_whatever_becomes_of_the_table_and_the_session`
  in `crates/sql/src/utility/tests/checks.rs`; `checks_are_kept_in_the_order_of_their_names_until_the_table_goes` in `crates/catalog/tests/checks.rs`.
- AC-452: `scripts/server-vs-pg.sh 'checked_*' 1`, CPU time a transaction against Postgres 17.12, best of three:

| Workload | Postgres | pscale | ratio |
|---|---|---|---|
| `checked_insert_1` | 65.6 µs | 59.4 µs | 0.91 |
| `checked_insert_100` | 293 µs | 180 µs | 0.61 |
| `checked_update_1` | 98.0 µs | 72.0 µs | 0.73 |
| `checked_update_100` | 530 µs | 180 µs | 0.34 |

  A table without a `CHECK`: `PSCALE_SESSION_LOOP=insert:<n>` of `crates/gateway/benches/session.rs` under callgrind takes 53,606 instructions a statement, 53,550 before the change (0.1% more); `update_pk` 68,438 and 68,244 (0.3% more).
- Definitions at the same time: `others_definitions_do_not_disturb_one_that_makes_up_a_name` in `crates/catalog/tests/checks.rs`, seen failing with `XX001` when the catalog was read only once.

## Sequences, `serial` and identity columns (M3.132)

- AC-453: `sessions_answer_as_postgres_does` in `crates/gateway/tests/oracle.rs` replays `sequences.txt`, some 310 statements recorded from Postgres 17.12, and the test of the same name in `crates/node/tests/cluster_spread.rs` with the tables in three groups. One answers otherwise: the numbers that a failed `INSERT` took.
  `the_files_answer_as_postgres_does` in `crates/gateway/tests/regress.rs`: 203 statements of `sequence.sql` answer alike and 103 of `identity.sql`; the others need roles, temporary tables, `ALTER TABLE`, `COPY`, `MERGE`, views or the system catalogs.
  `sessions_at_once_get_numbers_of_their_own`, `a_change_keeps_others_waiting` and `an_undone_change_gives_back_what_memory_had` in `crates/catalog/tests/sequences.rs`; `no_leader_gives_a_number_again` in `crates/node/tests/cluster.rs`.
- AC-454: `few_numbers_cost_a_write` in `crates/catalog/tests/sequences.rs`: 330 calls change the log's row ten times. `values_take_the_numbers_of_all_rows_at_once` in `crates/exec/src/func/sequence_tests.rs`: rows written in an `INSERT` ask once for all their numbers. CPU time a transaction, microseconds, one client, both servers in one run (`scripts/server-vs-pg.sh`, this 4-core VM, provisional):

  | Statement | Postgres 17.12 | pscale | Ratio |
  |---|---|---|---|
  | `INSERT` of 1,000 rows, `serial` key | 2,350 | 1,150 | 0.49 |
  | of 100 rows | 373 | 280 | 0.75 |
  | of one row, `RETURNING id` | 53.8 | 59.4 | 1.10 |
  | of one row, no sequence | 50.0 | 50.0 | 1.00 |
  | `SELECT nextval(..)` | 23.5 | 25.2 | 1.07 |

  One row takes more than Postgres's: 6,400 instructions more than without a sequence, and each 32nd waits for the disk once more, where Postgres flushes that record with the transaction's own. To write it with the caller's commit is left for later: it holds only where both are in one group. Statements without a sequence, instructions each: `insert` 53,606 before and 53,899 after, `update_pk` 68,438 and 69,075.

## `DROP INDEX` (M3.136)

- AC-461: `sessions_answer_as_postgres_does` in `crates/gateway/tests/oracle.rs` replays `drops.txt`, recorded from Postgres 17.12. `who_commits_beside_a_dropped_index_is_in_some_order` in `crates/txn/tests/dropped_index.rs`: 4,000 random interleavings of up to six transactions and a drop, half of them as in a spread database.
  Those that commit read what they would have in some order. It fails without any one of: the locks moved, a read between the drop and its commit noted, the edge to who drops, the refusal of a read after it, the key read in a spread database. `a_drop_does_not_pass_who_read_the_index_and_is_prepared` in `crates/txn/tests/serial_dropped.rs`: a reader in doubt, and drops at each level.
  `a_snapshot_has_no_index_that_was_dropped_before_it` in `crates/gateway/tests/dropped_index.rs`: two sessions at one snapshot beside 300 drops, which found missed rows before the catalog waited. In a spread database a lookup by an index at SERIALIZABLE takes about 25 ns more of 300 for the key that a drop writes (provisional).
  `a_drop_hides_no_cycle` and `a_drop_waits_for_no_reader` in `crates/gateway/tests/dropped_index.rs`, `a_drop_hides_no_cycle_over_groups` in `crates/node/tests/cluster_dropped_index.rs`.

## `ALTER TABLE` without a rewrite (M3.133)

- AC-456: `sessions_answer_as_postgres_does` in `crates/gateway/tests/oracle.rs` replays `alters.txt`, some 640 statements recorded from Postgres 17.12, statements prepared before a change among them, and `alters_random.txt`, 600 random ones; the test of the same name in `crates/node/tests/cluster_spread.rs` does so with the tables in three groups.
  `the_files_answer_as_postgres_does` in `crates/gateway/tests/regress.rs`: 564 statements of `alter_table.sql` answer alike. `nothing_is_left_of_what_was_added_and_taken_away` in `crates/catalog/tests/alter.rs`. What is not built is refused: `what_is_not_built_is_refused` in `crates/sql/src/utility/tests/alter.rs`.
  Some 50 more runs of 300 to 400 random statements each (a script that asks Postgres what there is to name) differ only in what depends on the order of a table's rows, which of several duplicates or broken rows is told of, and in the numbers of a sequence after an `INSERT` that failed.
- AC-462: `no_row_slips_past_a_constraint_that_is_added`, `no_value_moves_when_a_column_changes`, `a_change_waits_for_no_reader` and `a_snapshot_keeps_its_nulls_after_its_own_change` in `crates/gateway/tests/altered.rs`. The third found that `NOT IN` trusted a `NOT NULL` newer than the snapshot.
  `no_row_slips_past_a_constraint_over_groups` and `no_value_moves_over_groups` in `crates/node/tests/cluster_altered.rs` do the first two over three nodes, the table in another group than the catalog. What a new default or `CHECK` names cannot go meanwhile: two sessions in `alters.txt`, in each order, and `what_goes_after_it_was_looked_up_is_missed` in `crates/catalog/tests/alter.rs`, for the moment
  between the look and the lock. A run of `alters.txt` over a store that writes files all the time (`PSCALE_GATEWAY_FILES=1`) found that one.

## `ADD COLUMN` (M3.137)

- AC-455: `a_column_comes_and_goes_for_the_same_writes_whatever_the_rows` in `crates/catalog/tests/alter.rs`: tables of 1, 20 and 3,000 rows grow by the same bytes at each of five changes, and every row is stored as before.
  `sessions_answer_as_postgres_does` in `crates/gateway/tests/oracle.rs` replays `adds.txt`, some 200 statements, and `adds_random.txt`, 500 random ones, recorded from Postgres 17.12, in memory and with `PSCALE_GATEWAY_FILES=1` and `3000`.
  Some 60 more random runs of 200 to 350 statements, 32 of them over files, differ only in what depends on the order of a table's rows: which of several duplicates or broken rows is told of. One of them found that an `INSERT` into two `GENERATED ALWAYS` columns told of the first in the statement, not in the table.
  What rows lack is bounded: `what_rows_lack_has_a_limit` in `crates/gateway/tests/altered.rs`, 320 MB of values read and tested within a statement's 256 MB. A column of vectors: `an_index_over_an_added_column_has_the_rows_from_before` in `crates/node/tests/nearest.rs`.
- AC-462 for added columns: `an_index_over_an_added_column_has_the_rows_from_before` in `crates/node/tests/matching.rs` for the words of a default, `every_row_has_an_added_column` and `a_snapshot_has_the_columns_added_since` in `crates/gateway/tests/altered.rs`, `every_row_has_an_added_column_over_groups` in `crates/node/tests/cluster_altered.rs`.
- Speed, provisional, on a shared cloud host: `scripts/server-vs-pg.sh 'added_*' 1`, CPU for one statement against Postgres 17.12. A row by its key, two of whose three columns it lacks, takes 0.85 of Postgres's. Over 100,000 such rows, with
  both servers held to one core, a sum of columns that they lack takes 0.61, and one of columns that they have 0.69. With helper threads on four cores the same two take 0.86 to 0.93 and 0.97 to 1.14 of the CPU, in 0.4 of the time.

## Types and primary keys (M3.138)

- AC-463: `sessions_answer_as_postgres_does` in `crates/gateway/tests/oracle.rs` replays `retypes.txt`, `rekeys.txt`, `rekeys_random.txt`, `gin_alters.txt` (tables with text indexes), and `lock_alters.txt` (`FOR UPDATE` of their rows), some 1,070 statements recorded from Postgres 17.12, in memory and with `PSCALE_GATEWAY_FILES=1` and `3000`, and
  the test of the same name in `crates/node/tests/cluster_spread.rs` with the tables in three groups. `the_files_answer_as_postgres_does` in `crates/gateway/tests/regress.rs`: 693 statements of `alter_table.sql` answer alike, 65 more than without this part.
  Some 125 random runs of 300 to 500 statements each, 52 of them over files, found a `DROP COLUMN` that failed after a primary key went in the same statement, and two orders in which errors were told. What still differs:
  which of several rows or indexes a write breaks is told of; a duplicate of a new primary key is told of after errors of later steps; and a change to the type that a column has already does not put its index behind the others.
- AC-463, beside writers: `no_row_is_lost_or_doubled` in `crates/gateway/tests/altered.rs`, `no_row_is_lost_or_doubled_over_groups` in `crates/node/tests/cluster_altered.rs`. AC-462 for older snapshots: `a_snapshot_is_refused_what_was_stored_anew` in `crates/gateway/tests/altered.rs`; `what_is_stored_alike_is_not_written` there reads such a snapshot after 12 changes that write no row.
  `no_number_of_rows_is_given_again` in `crates/catalog/tests/alter.rs` opens the database again between changes: a review found that an index could get the number of a table's rows.
  A SERIALIZABLE reader of rows or entries that go is still found out: `a_rewrite_hides_no_cycle` in `crates/gateway/tests/dropped_index.rs`, `a_drop_hides_no_cycle_over_groups` in `crates/node/tests/cluster_dropped_index.rs`, and `crates/txn/tests/serial_dropped.rs`.
- Speed, provisional, one run each of 500,000 rows in a release build: another type of a column with an index 1.07 s, Postgres 0.62; of the key 1.92 and 0.62; `ADD PRIMARY KEY` 1.47 and 0.10, a key dropped 1.81 and 0.003, where Postgres writes no row.

## Foreign keys (M3.134)

- AC-457: `no_reference_is_broken` in `crates/gateway/tests/referring.rs`: four writers at every level insert, delete and move rows of both tables while a fifth session drops and adds the key and changes the type of the column that refers. Without the lock on the row referred to it fails within 2 s, and so it does if the key gets another number with the type, which a review found. `no_reference_is_broken_over_groups` in `crates/node/tests/cluster_referring.rs` has the tables on two nodes and the catalog on a third.
  `the_specs_answer_as_postgres_does` in `crates/gateway/tests/isolation.rs`: 16 files in which a row goes, or gets another key, while another session refers to it, in every order that Postgres can run, for each action and level; 4 of them are Postgres's own. The question itself: `crates/txn/tests/refer.rs`, and `crates/store/tests/parts_random.rs` over simulated nodes.
  With tables on three nodes an insert was refused at times though the row was there, since its commit had not reached its group: `a_key_that_was_just_written_is_found` in `crates/node/tests/cluster_referring.rs` and `a_row_in_doubt_is_waited_for_by_who_refers_to_it` in `crates/txn/tests/prepared_edges.rs`, both seen failing.
- AC-458: `sessions_answer_as_postgres_does` in `crates/gateway/tests/oracle.rs` replays `foreign.txt`, `foreign_later.txt`, `foreign_more.txt`, `foreign_many.txt`, `foreign_found.txt`, `foreign_conflict.txt` (with `ON CONFLICT`) and `foreign_locks.txt` (beside `FOR UPDATE` and its kin), some 890 statements recorded from Postgres 17.12, and the test of the same name in `crates/node/tests/cluster_spread.rs` with the tables in three groups.
  `the_files_answer_as_postgres_does` in `crates/gateway/tests/regress.rs`: 480 statements of `foreign_key.sql` answer alike; the others need partitions, `INHERITS`, schemas or temporary tables. Some 880 random runs differ only in which of several broken rows is told of and in the order in which an `UPDATE` moves keys.
  Speed, provisional, on a shared cloud host: `scripts/server-vs-pg.sh 'refer_*'`, CPU for one statement against Postgres 17.12 with one and eight clients: a row inserted 0.81 and 0.76, 100 rows with 100 keys 0.25 and 0.41, 100 rows with one key 0.19 and 0.33, a row given another key 0.77 and 0.76. Instructions of a statement on a table without a foreign key, by callgrind: 0.3% more.

## Views (M3.135)

- AC-459: `sessions_answer_as_postgres_does` in `crates/gateway/tests/oracle.rs` replays `views.txt` and `view_locks.txt` (rows locked through views), some 540 statements recorded from Postgres 17.12, and the test of the same name in `crates/node/tests/cluster_spread.rs` with the tables in three groups.
  `the_files_answer_as_postgres_does` in `crates/gateway/tests/regress.rs`: 121 statements of `create_view.sql` answer alike; most others need schemas or temporary views. Some 200 random runs of 200 to 300 statements each, 50 of them over files, differ only in which of several views is told of.
  `a_view_means_what_it_did_when_its_tables_have_other_names` in `crates/sql/tests/stored_views.rs` renames tables and columns and gives their names to others. `a_table_is_not_changed_while_a_view_of_it_is_made` in `crates/catalog/tests/views.rs` has another session between the reading and the storing of a view. `a_long_chain_of_views_is_dropped_on_a_small_stack` there: a review found that a chain put together from finished ones ended the process.
  `pg_get_viewdef`: `viewdefs.txt`, `viewdefs_later.txt`, `viewdefs_locks.txt` and `viewdefs_random.txt` of the same oracle, about 300 views in three layouts, and again after each of a dozen renames and new columns, all as Postgres 17.12 writes them. `the_views_of_the_system_are_written_as_postgres_does` in `crates/syscat/src/describe/views.rs` reads Postgres's own views and writes them back. Some 320 random runs of 30 views each show the same text but for views that one of the two refuses, and 450 views made again from the text of theirs gave that text again.
  Writes through views: `views_written.txt` of the same oracle, some 380 statements in one session and two at once, `dumped.txt` with what `pg_dump` writes of tables, sequences, views and keys, and 372 statements of `updatable_views.sql` in the files' test (the others need `MERGE`, rules, triggers, inheritance, partitions, `ON CONFLICT` or roles). Some 600 random runs of 220 statements each over nested views differ only in which of several broken rows is told of, and in updates that move keys onto each other. `what_is_wrong_with_or_in_a_view_is_said` in `crates/sql/tests/views.rs`.

## Expressions as text (M3.131)

- AC-460: `expressions_are_written_back_as_postgres_does` in `crates/catalog/tests/shown.rs`: about 430 conditions and defaults of `oracle/shown.sql`, plain and pretty, against what Postgres 17.12 wrote. Four differ, each with its reason in the test, and mean the same. `a_deep_check_is_read_and_kept` in `crates/sql/tests/oracle.rs` writes chains of 3,000 to 5,000 operators back.
