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

## Not built yet

- AC-453: NOT-RUN: not built yet, it comes with M3.132.
- AC-454: NOT-RUN: not built yet, it comes with M3.132.
- AC-455: NOT-RUN: not built yet, it comes with M3.133.
- AC-456: NOT-RUN: not built yet, it comes with M3.133.
- AC-457: NOT-RUN: not built yet, it comes with M3.134.
- AC-458: NOT-RUN: not built yet, it comes with M3.134.
- AC-459: NOT-RUN: not built yet, it comes with M3.135.
- AC-460: `expressions_are_written_back_as_postgres_does` in `crates/catalog/tests/shown.rs`: about 430 conditions and defaults of `oracle/shown.sql`,
  plain and pretty, against what Postgres 17.12 wrote. Four differ, each with its reason in the test, and mean the same.
  `a_deep_check_is_read_and_kept` in `crates/sql/tests/oracle.rs` writes chains of 3,000 to 5,000 operators back.
