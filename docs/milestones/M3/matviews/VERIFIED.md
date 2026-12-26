# M3 part: materialized views and tables that a query fills, evidence

Numbers were taken on a shared 4-core cloud host and are provisional.

- AC-550: `sessions_answer_as_postgres_does` in `crates/gateway/tests/oracle.rs` replays `matviews.txt`, `matviews_indexed.txt`, `matviews_shown.txt`, `matviews_sessions.txt`, `matviews_path.txt` and `matviews_kinds.txt`, some 570 lines recorded from Postgres 17.12, in memory and with `PSCALE_GATEWAY_FILES=65536`; the test of the same name in `crates/node/tests/cluster_spread.rs` does so with the tables in three groups.
  `the_files_answer_as_postgres_does` in `crates/gateway/tests/regress.rs`: 134 statements of `matview.sql` answer alike, the others need what is not built. What differs is in `differences.toml` with its reason.
- AC-551: `sessions_answer_as_postgres_does` in both files with `filled.txt`, whose last part is in the extended protocol: parameters of six types, statements run twice, two in one pipeline, and a materialized view with a parameter, which is refused. Recording that part found that parameters were not taken. `select_into.sql`: 36 statements answer alike.
  `what_is_made_is_told`, `the_query_is_kept_as_text`, `what_is_wrong_with_the_query_is_told_first` and `an_explain_is_of_the_query` in `crates/sql/src/utility/tests/filled.rs`.
- AC-552: `no_refresh_of_few_rows_is_seen_in_part` and `no_refresh_of_many_rows_is_seen_in_part` in `crates/gateway/tests/refreshed.rs`: three writers, two readers and one session that refreshes in five ways, 200 and 1,500 rows; at the end the view is the table, row by row, by the rows and by either index. In memory and with files of 1, 3,000 and 65,536 bytes.
  `no_refresh_is_seen_in_part_over_groups` in `crates/node/tests/cluster_refreshed.rs` does so over three nodes.
- AC-553: `no_refresh_of_few_rows_is_seen_in_part` and the others of AC-552: every reader has a sum and a count that no refresh changes. `matviews_sessions.txt` has two sessions, refreshes that wait for one another and that are rolled back among them. `an_older_snapshot_never_sees_other_rows` in `crates/gateway/tests/refreshed.rs`.
- AC-554: `the_specs_answer_as_postgres_does` in `crates/gateway/tests/isolation.rs` runs `matview-write-skew` as Postgres has it, `matview-many-rows`, the same with more rows than are deleted one by one, and `matview-first-rows`, with a view that had none, every permutation of the three.
- AC-555: `definitions_answer_as_postgres_does` in `crates/catalog/tests/ddl_oracle.rs`; `a_materialized_view_is_there_after_a_restart` in `crates/catalog/tests/matviews.rs`.
- AC-556: `sessions_answer_as_postgres_does` in `crates/gateway/tests/oracle.rs` with `matviews_shown.txt`.
- AC-557: OBSERVED-NOT: `scripts/filled-vs-pg.sh` in a release build with thin LTO, the median of five, of three at 300,000 rows. Every shape of 10 and 1,000 rows takes 0.27 to 0.96 of Postgres's time, `CONCURRENTLY` and views of a `GROUP BY` 0.21 to 0.70 at every size. Milliseconds of the others, with their share of Postgres's:

  | Rows | create | refresh | refresh, 2 indexes | `CREATE TABLE AS` |
  |---|---|---|---|---|
  | 100,000 | 49.8, 1.01 | 48.7, 1.18 | 152, 1.61 | 51.4, 1.11 |
  | 300,000 | 157, 1.16 | 155, 1.13 | 476, 1.84 | 151, 1.15 |

  So large copies miss it by 1 to 18%, and a refresh of them with two indexes by 61 to 84%. OQ-105 has where the time goes and what would change it, and M3.174 is to do it. A server without an object store keeps everything it wrote in memory, so 500,000 rows five times over were refused with `53200` and were left out.
  Statements that touch no such table, instructions each under callgrind (`PSCALE_SESSION_LOOP`, `crates/gateway/benches/session.rs`), before and after: `select_pk` 33,226 and 33,260, `insert` 69,450 and 69,097, `update_pk` 85,179 and 85,289.
- Writes that only their transaction knows: `they_are_as_ordinary_writes` in `crates/txn/tests/fresh.rs` runs random transactions with savepoints beside twins that write the ordinary way and compares every read, scan and commit; `they_are_charged_and_refused_like_others` and `who_reads_waits_for_a_commit_on_its_way` there. `engine/fill` in `crates/txn/benches/engine.rs`: 400,000 of them 67 ms, 184 as ordinary writes; 20,000 of them 2.6 ms and 4.4.
- A row from columns: `a_row_written_from_columns_is_the_encoded_row` in `crates/exec/src/row/write.rs`, one type of each layout; `crates/exec/benches/written.rs`: 27.9 ns a row of five columns, 99.3 by way of values.
- No protocol between nodes or groups changed, so no model was changed: what a refresh commits is one transaction of writes, and those that skip the lock table are only taken where one group's engine decides alone.
- Mutation tests: 688 mutants of the changed lines compile and were tried, all in one build (`cargo mutants --in-diff` names 1,003, and the others do not compile). Tests that were there caught 601. New ones caught 21 of the rest: `matviews_kinds.txt` and the end of `matviews_path.txt`, `matview-first-rows`, and unit tests of the write set, the list of index entries, the log's window, the number of columns, the memtable's size and the group that a table is put into.
  One of the 21 matters: a SERIALIZABLE refresh whose writes skip the lock table, and that only adds rows, would have let a cycle commit. The 66 that are left, by what they touch:
  - 25: what `Filling` hands on of the statement's catalog and no query of rows asks for; the plan cache is not used there, so versions count for nothing.
  - 22: limits of buffers and lists, and shortcuts past a slower way with the same result (`AlignedBuf::reserve`, `is_plain`, `has_into`, `Tree::goes_on`, `WriteSet::fresh`, `Runs::from`, `fill`'s pieces, the sums that a refresh compares with them).
  - 11: how many rows the system tables are thought to have, which only plans see.
  - 8: equal by what is always so there: parts of a definition that an insert does not look at, a view called `from` that is found whatever its name, a row number that is never given out twice, an error of something that is not built.
