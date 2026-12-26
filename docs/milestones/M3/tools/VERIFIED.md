# M3 part verified: what common Postgres tools need

Evidence per acceptance criterion, on 4 shared cloud cores; times are provisional. Decisions are in OQ-90, OQ-97, OQ-99 and
OQ-100. The files under `oracle/` are those of
`crates/gateway/tests/oracle`: sessions recorded from Postgres 17.12, run also in a database that lies in several groups; its
`differences.toml` has the reason of each answer that is another.

- AC-400: `psql_prints_what_it_prints_against_postgres`, psql 17's own output over `shop.sql`.
- AC-401: `sessions_answer_as_postgres_does` over `oracle/regs.txt`, `oracle/names.txt` and `oracle/arrays.txt`; `every_object_is_found_by_the_name_it_prints_as`.
- AC-402: `sessions_answer_as_postgres_does` over `oracle/catalogs.txt`, `oracle/rights.txt` and `oracle/standard.txt`: digests of all rows that every database has, and the rows of a user's own objects.
- AC-403: `sessions_answer_as_postgres_does` over `oracle/catalogs.txt`, two sessions.
- AC-404: `sessions_answer_as_postgres_does` over `oracle/catalogs.txt`, "Nobody defines anything there".
- AC-405: `a_view_is_a_subquery_with_a_name`, `what_is_wrong_with_or_in_a_view_is_said`, `a_table_that_a_view_names_in_a_text_is_the_one_of_its_own_path`.
- AC-406: `sessions_answer_as_postgres_does` over `oracle/standard.txt` and `oracle/rights.txt`.
- AC-407: `rows_are_paid_for_before_they_are_made`, `rows_that_are_made_are_paid_for`.
- AC-408: `sessions_answer_as_postgres_does` over `oracle/told.txt`; `the_views_of_the_system_are_written_as_postgres_does`.
- AC-409: `a_size_is_that_of_the_rows_and_of_the_entries`, `a_thousand_tables_are_told_in_one_statement`, `a_weight_is_near_the_truth_whatever_else_was_written`,
  `a_size_is_told_after_a_restart`, `short_ranges_in_files_are_right_to_a_block`; `sessions_answer_as_postgres_does` over `oracle/told.txt`.
- AC-410: `sessions_answer_as_postgres_does` over `oracle/copying.txt`; `lines_are_the_same_however_they_are_cut`; Postgres's `copy.sql` and `copy2.sql`
  by `the_files_answer_as_postgres_does`. By hand, 30,000 random inputs against Postgres 17.12, no difference.
- AC-411: `sessions_answer_as_postgres_does` over `oracle/copies.txt`; `the_files_answer_as_postgres_does` over Postgres's `copyselect.sql`.
- AC-412: `what_is_larger_than_memory_streams`, 1 GiB out and 200 MiB in.
- AC-420: `sessions_answer_as_postgres_does` over `oracle/cursors.txt` and `oracle/executes.txt`; Postgres's `portals.sql` and `prepare.sql`.
- AC-430: `a_document_reads_as_json`, `rows_found_by_a_join_s_keys_are_counted_once`, `rows_that_a_join_s_condition_drops_are_counted`, `sessions_answer_as_postgres_does` over `oracle/explains.txt`; by hand,
  the true counts under `ANALYZE` of 600 random joins. NOT-RUN: the readers of pgAdmin, pganalyze and `auto_explain`'s viewers; the keys were compared with Postgres's instead.
- AC-435: `result_oracle`, `describe_oracle`, `executor_oracle`; `a_value_is_that_of_its_row`, `answers_and_members_are_within_the_budget`; Postgres's `subselect.sql` and `join.sql`; `scripts/subqueries-vs-pg.py`, no difference.
- AC-436: `result_oracle`, `error_oracle`; Postgres's `select_distinct_on.sql`, all of it.
- AC-437: `sessions_answer_as_postgres_does` over `oracle/records.txt`; `result_oracle`, `error_oracle`.
- AC-438: `a_constant_crosses_an_equality`, `an_outer_join_tells_the_side_whose_rows_may_be_missing`, `a_join_marks_the_tables_with_an_index_on_its_columns`,
  `keys_are_looked_up_among_the_rows_with_a_value`, `result_oracle`.
- AC-439: `sessions_answer_as_postgres_does` over `oracle/classes.txt`; `a_class_is_kept_unless_it_is_the_type_s_own`; Postgres's `create_index.sql` and `insert_conflict.sql`.
- AC-440: `tools_read_what_they_read_from_postgres`, 380 queries of 12 tools: 351 answers are Postgres's, 29 are listed with a reason in `tests/tools/differs.tsv`.
  `scripts/real-tools.sh`, 11 tools at pinned versions: 53 of 60 steps end as on Postgres; seven are listed in `scripts/real-tools/differs.tsv` and need enums, or indexes with `DESC`, `WHERE` or `INCLUDE`.
- AC-441: `scripts/dump-vs-pg.sh`: the dumps of both servers are the same text and restore into both; `sessions_answer_as_postgres_does` over `oracle/dumped.txt` and `oracle/view_rules.txt`.
- AC-442: `sessions_answer_as_postgres_does` over `oracle/upkeep.txt`; `the_specs_answer_as_postgres_does` over `lock-table.spec`; Postgres's `vacuum.sql`.
- AC-443: `sessions_answer_as_postgres_does` over `oracle/exports.txt`; `another_transaction_sees_the_same`, `a_snapshot_is_kept_while_its_transaction_reads_on`, `a_snapshot_is_the_same_through_every_node_and_in_every_group`,
  `a_group_keeps_a_pinned_view_that_nobody_read_there`; `scripts/dump-vs-pg.sh` with `-j`.
- AC-447: `sessions_answer_as_postgres_does` over `oracle/truncates.txt`; `few_rows_are_deleted_and_many_are_left_behind`, `no_number_is_given_again`, `an_older_snapshot_is_never_shown_an_empty_table`; Postgres's `truncate.sql`.
- AC-448: `sessions_answer_as_postgres_does` over `oracle/comments.txt`; `comments_are_there_after_a_restart_and_go_with_what_has_them`, `comments_are_bounded_one_by_one_and_together`.
- AC-449: `sessions_answer_as_postgres_does` over `oracle/schemas.txt`; `schemas_are_there_after_a_restart_and_no_number_is_used_twice`, `a_schema_that_is_dropped_waits_for_who_makes_something_in_it`; Postgres's `namespace.sql`.
- AC-445: `scripts/copy-vs-pg.sh`, `scripts/cursors-vs-pg.sh`, `scripts/tools-vs-pg.sh`, `scripts/lookups-vs-pg.sh`: parts of Postgres's CPU or time on one core:

  | Path | Part |
  |---|---|
  | `COPY FROM`; `COPY TO`, 18 cases | 0.52 to 1.00; 0.25 to 0.56 |
  | queries of tools, all of each tool's, psql's `\d` among them | 0.29 to 1.00 |
  | cursors: `DECLARE` and `FETCH`; `PREPARE` | 1.00; 0.93 |
  | `EXECUTE` of a read; of an `INSERT`, which may miss 1.0 by a hundredth | 0.89; 0.99 to 1.01 |
  | joins within a tenant's rows | 0.28 to 0.46 |
  | subqueries for each row and `LATERAL`, through the server; in the executor | 0.17 to 0.97; 0.08 to 0.91 |
  | `TRUNCATE` of 10, 300 and 100,000 rows (`scripts/truncate-vs-pg.sh`) | 0.15, 0.41 and 0.42 |

  NOT-RUN: `select_pk` and `insert_one` of `crates/gateway/benches/session.rs` from before this part against now.

- AC-446: `scripts/gate.sh` holds each crate at 95% of lines or more. 90% of 5,638 mutants are caught, and [mutants.md](mutants.md) has a reason for each that is not.
