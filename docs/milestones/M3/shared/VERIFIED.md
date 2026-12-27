# M3 part: databases with the same schema share it, evidence

Run on a shared cloud machine of 4 cores, so every time and size is provisional. Tests: `cargo nextest run -p pscale-catalog -p pscale-gateway`.

- AC-800: `equal_schemas_are_one_and_a_change_parts_only_what_it_changes`, over stored catalogs, a migration of one and then of the other included; for a node's databases `databases_have_one_copy_of_a_schema_until_they_are_closed`.
- AC-801: `every_catalog_is_what_its_own_rows_say`, 12 seeds each time and 200 once (`PSCALE_FUZZ_SEEDS=200`, 23 s), and `what_differs_in_one_thing_is_not_taken_for_the_same`: 46 schemas that differ from another in one thing, with the same ids.
- AC-802: `databases_have_one_copy_of_a_schema_until_they_are_closed`, `equal_schemas_are_one_and_a_change_parts_only_what_it_changes`, and `a_set_holds_little_that_is_over` for a node that closes nothing.
  14 faults planted by hand, one at a time, in `shared.rs` and where the gateway uses it: each comparison left out or always true, no sweep of tables, of wholes or while a set grows, nothing kept, a node's databases without a common set, and none swept as they close. Each fails a test; the whole's comparison of schemas did only once a test had two databases with nothing but
  a schema.
- AC-803: `nothing_is_given_twice_or_lost_however_databases_are_closed`, 30 seeds each time and 1,000 once (160 s in four processes); it rolls back tables with rows, looks for ids given twice, and for rows that turn up in a table made later. `ids_of_a_commit_whose_client_is_gone_stay_taken`, `what_was_rolled_back_is_given_out_again_once_nobody_has_some` and `what_is_kept_hears_once_how_it_ended` for each way a transaction ends; `a_migration_that_failed_and_ran_again_gives_the_same` and `what_is_there_already_takes_no_id`
  for what it is for; `ids_come_back_with_nothing_of_what_had_them` for a session that took numbers of a sequence which was rolled back. Nine faults planted, one at a time: no id given back, given back while another transaction has some, one of unknown end given back, the store telling of every end as a rollback or of none, nothing kept with the transaction, `currval` kept, a commit told only once its session drops the transaction, an id kept that `IF NOT EXISTS` had no use for. Each fails a test.
- AC-804: NOT-RUN: not built yet (M3.282).
- AC-805: NOT-RUN: not built yet (M3.282).
- AC-806: NOT-RUN: not built yet (M3.282).
- AC-807: NOT-RUN: not built yet (M3.282).
- AC-808: NOT-RUN: not built yet (M3.282).
- AC-809: in part, `cargo bench -p pscale-node --bench same_schema -- 60`. Memory for each of 50 databases after the first ten, in KB, by jemalloc's resident pages, which can be some KB off either way:

  | | open, before | open, now | plans of 40 joins, now as before |
  |---|---|---|---|
  | the same schema | 197 | 7.5 | 584 |
  | a migration failed in it and ran again | 197 | 4.4 | 589 |
  | a column of its own | 197 | 0 or less | 600 |
  | a table of its own | 197 | 0 or less | 588 |

  The failure came after a varying number of tables, and there were up to 17 tables of a tenant's own, so what such databases define repeats among them. Where it doesn't, each takes what it took before. The plans are shared by M3.282.
- AC-810: NOT-RUN: not built yet (M3.282). Of definitions alone: the first answer of a database that was closed takes 1,970 µs at the median where it took 1,942, 1.4% more (`cargo bench -p pscale-node --bench idle -- 300`).
