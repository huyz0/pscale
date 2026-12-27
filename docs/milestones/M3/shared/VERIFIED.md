# M3 part: databases with the same schema share it, evidence

Run on a shared cloud machine of 4 cores, so every time and size is provisional. Tests: `cargo nextest run -p pscale-catalog -p pscale-gateway`.

- AC-800: `equal_schemas_are_one_and_a_change_parts_only_what_it_changes`, over stored catalogs, a migration of one and then of the other included; for a node's databases `databases_have_one_copy_of_a_schema_until_they_are_closed`.
- AC-801: `every_catalog_is_what_its_own_rows_say`, 12 seeds each time and 200 once (`PSCALE_FUZZ_SEEDS=200`, 23 s), and `what_differs_in_one_thing_is_not_taken_for_the_same`: 46 schemas that differ from another in one thing, with the same ids.
- AC-802: `databases_have_one_copy_of_a_schema_until_they_are_closed`, `equal_schemas_are_one_and_a_change_parts_only_what_it_changes`, and `a_set_holds_little_that_is_over` for a node that closes nothing.
  14 faults planted by hand, one at a time, in `shared.rs` and where the gateway uses it: each comparison left out or always true, no sweep of tables, of wholes or while a set grows, nothing kept, a node's databases without a common set, and none swept as they close. Each fails a test; the whole's comparison of schemas did only once a test had two databases with nothing but
  a schema.
- AC-803: `nothing_is_given_twice_or_lost_however_databases_are_closed`, 30 seeds each time and 1,000 once (160 s in four processes); it rolls back tables with rows, looks for ids given twice, and for rows that turn up in a table made later. `ids_of_a_commit_whose_client_is_gone_stay_taken`, `what_was_rolled_back_is_given_out_again_once_nobody_has_some` and `what_is_kept_hears_once_how_it_ended` for each way a transaction ends; `a_migration_that_failed_and_ran_again_gives_the_same` and `what_is_there_already_takes_no_id`
  for what it is for; `ids_come_back_with_nothing_of_what_had_them` for a session that took numbers of a sequence which was rolled back. Nine faults planted, one at a time: no id given back, given back while another transaction has some, one of unknown end given back, the store telling of every end as a rollback or of none, nothing kept with the transaction, `currval` kept, a commit told only once its session drops the transaction, an id kept that `IF NOT EXISTS` had no use for. Each fails a test.
- AC-804: `a_statement_is_planned_once_for_all_databases` and `a_prepared_statement_is_planned_once_for_all_databases`, each with what else a plan depends on changed; `a_statement_has_four_common_plans_for_other_sizes`; through a node `a_database_runs_what_another_planned`, by simple queries and as a driver sends them, with the setting off, in a transaction that changed the schema, and in a database with a column more; `a_plan_of_an_older_schema_is_for_nobody_that_has_the_new_one`.
- AC-805: `a_common_plan_holds_no_constant`: no constant of three kinds is anywhere in a kept plan printed whole, nor in its words; statements where a constant is part of the plan stay with the database.
- AC-806: `answers_are_the_same_whoever_planned_them`: three databases with other rows and sizes on a node that shares and on one that does not, 120 reads, writes, prepared statements and changes of the schema each; every message is the same. 12 seeds each time, 150 others once (38 s in three processes).
- AC-807: `who_has_other_counts_gets_a_plan_of_its_own`, `constants_that_are_off_get_a_plan_beside_the_common_one` and `so_does_a_prepared_statement`. `what_is_prepared_anew_for_each_run_gets_a_better_plan_too` for a driver that keeps no statement. `what_is_prepared_with_constants_in_its_text_gets_a_better_plan_too` for constants that never come again. `a_plan_of_pairs_stays_with_its_database`. `three_tables_are_joined_as_well_by_shared_plans` and those of four and five tables: joins over sets of six databases whose tables have about the same sizes, half to twice, and other rows and skew, with constants at random that keep one row, few or most, against the same without sharing. In release:

  | tables | rows of a table, up to | joins | dearer by a tenth | cheaper by a tenth | by a shared plan, after the first run | of those dearer | work, of that alone |
  |---|---|---|---|---|---|---|---|
  | 3 | 8,000 | 6,000 | 61 | 32 | 597 | 2 | 1.004 |
  | 4 | 8,000 | 6,000 | 45 | 44 | 798 | 1 | 0.997 |
  | 5 | 8,000 | 6,000 | 68 | 87 | 689 | 1 | 0.986 |
  | 3 | 60,000 | 7,200 | 94 | 76 | 454 | 0 | 1.004 |
  | 4 | 60,000 | 7,200 | 227 | 267 | 586 | 1 | 0.979 |
  | 5 | 60,000 | 7,200 | 206 | 208 | 612 | 0 | 0.979 |

  So 5 of 3,736 later runs by a shared plan are dearer, 0.13%. Of a database's first run of the statement both plans are guesses, its own or another's: of 443 by a shared plan with the larger tables 36 are dearer and 27 cheaper, and together they do 11% less. The other runs are by plans that the databases made by their counts. Which those are depends on what ran before: without any sharing, a database that ran one more statement than its double did over 1.1 times its work in 2.8% of 8,000 joins of three tables and 5.1% of four, and under it about as often.
  Before plans of pairs were kept out, one run in 4,000 with five tables took 20 million where it took 168 without sharing. With 60 sets of databases a join of five tables ran out of its 1 GB, without sharing as with it: by guesses alone, the planner pairs small tables whose filters it thinks keep one row.
- AC-808: `a_node_holds_no_more_than_its_room`, `a_plan_that_is_refused_drives_none_out`, `a_plan_made_again_takes_no_more_room` and `a_statement_has_four_common_plans_for_other_sizes`.
  Of 36 faults planted in the code of shared plans, one at a time, 32 fail a test. The other four leave the role, the settings of the planner, the `search_path` or the types of the parameters out of a comparison whose hash has them too, so they would show only where two hashes are the same.
- AC-809: `cargo bench -p pscale-node --bench same_schema -- 1000`. Tables have 20 rows each, and each join runs three times. Memory for each of 990 databases after the first ten, in KB, by jemalloc's resident pages:

  | | open | plans of 40 joins |
  |---|---|---|
  | the same schema | 1.3 | 3.5 |
  | a migration failed in it and ran again | 0.4 | 3.7 |
  | a column of its own | 0.8 | 3.4 |
  | a table of its own | 1.4 | 7.4 |

  Before (60 databases, empty tables): 197 open and 588 for the plans. What is left is what a database counted of its own rows. The failure came after a varying number of tables. The column is the same in all of its kind, so they share plans too. There are up to 17 tables of a tenant's own, made before others. With 18 such schemas among 60 databases, what they define and plan repeats less: 7.6 and 80. Where nothing repeats, each takes what it took before.
- AC-810: a lookup by key, the first statement of `cargo bench -p pscale-gateway --bench session` takes 32,552 instructions a statement, 32,584 before (callgrind, 10,000 runs), and 4.65 µs, 4.54 before, medians of three in turns. With 1,000 databases of one schema that 4 clients use in turns, each preparing a join and running it (`cargo bench -p pscale-node --bench same_schema -- 1000 same`), medians of three rounds in turns:

  | | joins a second | CPU of the server each | without sharing |
  |---|---|---|---|
  | the first 40 of each database | 18,293 | 100 µs | 7,080, 312 µs |
  | the next 160 | 22,001 | 81 µs | 21,045, 84 µs |

  Of definitions: the first answer of a database that was closed takes 1,970 µs at the median where it took 1,942, 1.4% more (`cargo bench -p pscale-node --bench idle -- 300`).
