# M2 part verified: a dropped table's space is free again

- AC-510: `a_merge_drops_what_is_over_and_the_mark` (rows of the same commit, tables beside it, the last index of the bucket), `a_mark_stays_until_the_run_is_merged`, `a_mark_ends_its_rows_and_stays_while_some_may_be_left`, and
  `a_mark_ends_the_rows_behind_its_prefix_up_to_its_commit`. The tests of `over.rs` in pscale-fold were seen failing without the merge's rules.
- AC-511: `a_mark_counts_as_deletes_of_the_rows_do` (due within 10% of the same time), `a_dropped_table_is_due_by_its_size`, `a_dropped_table_goes_in_time`, `marks_are_counted` (random files against the counts' definition).
- AC-512: `who_does_not_see_the_drop_reads_on` (400 random histories of two databases, folded out of order and merged in part, half of them into files that end behind each key).
- AC-513: `a_dropped_table_leaves_nothing`, `a_dropped_schema_leaves_nothing`, `what_a_transaction_wrote_and_dropped_leaves_nothing`, `a_changed_table_takes_what_it_has` (type changes, constraints, index, column, `TRUNCATE`).
  Without the catalog's marks they fail: 200,616 bytes are left where a server that never had the rows has 6,529.
- AC-514: `a_table_dropped_is_gone_or_as_it_was`, `so_is_an_index`: the leader of either group dies after each of 60 steps, and every number of the table is looked at. `a_drop_does_not_pass_who_read_the_index_and_is_prepared` has who is refused beside a prepared
  SERIALIZABLE reader, `a_drop_hides_no_cycle_over_groups` the reader's side, and `sessions_answer_as_postgres_does` (script `dropped_serial`) both against Postgres 17.
- AC-515: `a_snapshot_from_before_reads_the_rows`.
- AC-516: `cargo bench -p pscale-fold --bench compact`, before and after by turns, four rounds (provisional, 4 shared cores), medians in ms: `flush/rows` 55.0 and 53.2, `flush/tiny` 33.9 and 34.2, `flush/wide` 21.3 and 22.0, `compact/merge` 81.0 and 78.5, `compact/gc` 58.2 and 58.9, `compact/tiny` 38.8
  and 38.4, `compact/wide` 46.8 and 48.0; rounds of one build differ by 10%. With a mark before all rows: `flush/tiny_over` 34.6 beside 34.2, `compact/tiny_over` 29.1 beside 28.6 for `compact/tiny_gc`. `scripts/drop-vs-pg.sh`, `DROP TABLE` with two indexes, medians: of an empty table 0.44 ms where Postgres 17 takes 1.34, of 1,000 rows
  0.42 for 1.53, of 200,000 rows 1.63 for 4.17.
- AC-517: planted faults (`cargo mutants` over the change). In pscale-sst and pscale-fold: of 68, 7 don't compile and the tests find the other 61. In pscale-catalog and pscale-txn: of 12 they found 9. Two changed the count that a drop
  writes, which `a_mark_says_how_many_rows_are_over` was written for; one ran out of time and is found by `a_drop_hides_no_cycle`. By hand, a table's drop that is in no conflict with who read it: `sessions_answer_as_postgres_does`.
