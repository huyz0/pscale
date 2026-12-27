# M3 part: idle databases are closed, evidence

Run on a shared cloud machine of 4 cores, so every time and size is provisional. Tests: `cargo nextest run -p pscale-gateway -p pscale-catalog -p pscale-node`.

- AC-740: `a_database_is_closed_when_nobody_has_used_it_for_a_while`, `the_time_begins_with_the_end_of_a_use`, `one_sweep_gives_back_all_numbers_and_closes` and `with_no_time_told_no_database_is_closed`.
- AC-741: `a_database_in_use_stays_open`, `whoever_has_the_data_keeps_a_database_open`, and `a_database_stays_open_while_a_commit_goes_on_without_its_client` for a commit and a search index.
- AC-742: `nothing_is_given_twice_or_lost_however_databases_are_closed`, 30 seeds each time and 1,000 once (`PSCALE_FUZZ_SEEDS=1000 cargo test --release -p pscale-gateway --test idle`, in four parts, 25 s). It failed from seed 0
  before AC-744 held.
- AC-743: `a_database_is_opened_by_one` and `a_database_that_was_not_opened_is_opened_by_the_next`.
- AC-744: `an_opening_knows_the_ids_of_a_commit_under_way`, seen failing first: 4 of 7 ids were given twice.
- AC-745: `a_node_closes_a_database_that_nobody_uses`.
- AC-746: `cargo bench -p pscale-node --bench idle`, which fails if it does not hold. Memory of the server's process in MB:

  | | before | all open | closed | all open | closed |
  |---|---|---|---|---|---|
  | with jemalloc's background threads | 160 | 906 | 200 | 907 | 205 |
  | without | 160 | 906 | 399 | 906 | 478 |

  746 MB taken, 95% and 94% given back. By jemalloc's own count 193 MB were allocated before and 177 after: no byte of a closed database stays. What does are its notes, 8.5 MB before and 23.3 after, which go
  with the most memory it ever had, and pages that are partly in use.
  The threads cost statements nothing that shows: `pgbench`, 4 clients, 8 runs each in turns, 48,541 against 49,048 lookups a second and 10,212 against 10,223 updates, where runs differ by 20%.
- AC-747: `cargo bench -p pscale-node --bench idle` for the first answer: a connection, and a join of two of the 40 tables. `cargo bench -p pscale-gateway --bench idle` for the sweep.

  | first answer, ms | p50 | p99 |
  |---|---|---|
  | in a closed database | 4.7 to 5.0 | 8.3 to 8.6 |
  | in an open one | 3.6 to 4.0 | 6.7 to 7.6 |

  A sweep over 100,000 open databases takes 14 ms, 0.14 ms for each 1,024 in one hold of the lock. One that closes them all takes 197 ms, most of it to free them, without the lock.
- AC-749: `a_sequence_loses_no_number_when_its_database_is_closed`, `numbers_given_back_are_given_out_again`, `numbers_not_given_back_are_skipped`, `one_sweep_gives_back_all_numbers_and_closes` and
  `a_database_is_closed_where_nothing_can_be_written`. The first fails without the commit.
- AC-748: 34 faults planted by hand, one at a time, in `opened.rs`, `idle.rs`, `numbers.rs` and the opening in `database.rs`, tried with `cargo nextest run`; 32 fail a test, among them each part of "is it used" left out, a time that is
  not begun anew, a sweep that ends after 1,024, an opening that reads the newest commit, and numbers given back twice or not at all.
  Two make no difference: `Memory::change` in `give_back_numbers` (numbers that memory has were counted when it got them), and the comparison of the stored state there (whoever changes the row takes the numbers out of memory
  first; it guards against one who does not).
