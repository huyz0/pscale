# M4 part verified: SERIALIZABLE across groups

Evidence per acceptance criterion. Run in a cloud session on 4 shared cores.

- AC-60: `scripts/model-check.sh` runs `model/SerialPrepare.tla`: two transactions 275,858 distinct states and three 4,133,553, no error;
  with each of its eight rules off the invariant that `model/README.md` names is violated.
- AC-61: `records_decode_to_what_was_encoded`, `other_lengths_are_refused`, `a_record_with_ranges_that_touch_or_are_out_of_order_is_refused`, `the_level_is_in_the_record`.
- AC-62: in the engine `of_two_that_write_what_the_other_read_one_commits`, `a_range_that_was_read_must_be_as_it_was`, `a_key_found_taken_was_read`, `a_key_found_free_was_read`,
  `who_wrote_nothing_is_never_refused_and_one_group_is_one_record`; over nodes `of_two_that_read_what_the_other_writes_one_commits`, `one_that_wrote_nothing_commits_whatever_changed`,
  `a_commit_asks_the_groups_it_read_if_it_wrote_in_any` (messages counted).
- AC-63: `what_was_read_in_a_group_is_held_by_its_next_leader`, `locks_or_reads_alone_let_the_log_go_with_their_outcome`, `and_so_it_is_with_leaders_and_messages_lost`.
- AC-64: `many_reads_take_bounded_room_and_none_is_forgotten`, `covers_what_was_read_and_no_more_while_there_is_room`, `who_remembers_reads_alone`.
- AC-65: `whoever_commits_saw_the_newest` and `and_so_it_is_with_leaders_and_messages_lost` in the gate; their `long` over 750 seeds of each kind found nothing. 18 faults planted in
  the engine are all noticed. Over whole nodes that die, are cut off and are held up, checked for any cycle: every third seed of `transfers_are_whole_whatever_happens_to_the_nodes`.
- AC-66: `the_specs_answer_as_postgres_does`, `sessions_answer_as_postgres_does`, `the_files_answer_as_postgres_does` (`crates/node/tests/cluster_spread.rs`); see below.
- AC-67: NOT-RUN: M4.24, but for the wait's bound: `a_commit_does_not_wait_for_ever_for_the_outcome_of_another`.
- AC-68: NOT-RUN: M4.24.

## Postgres's isolation specs with their tables in several groups

Of the 413 permutations of the specs that run at SERIALIZABLE 117 answer otherwise than Postgres 17. For each `some_order_gives`
runs the transactions that committed one after another in every order, until one gives the same answers and the same tables. In none are all refused;
`an_answer_of_no_order_is_found` shows that it can fail.

| Spec | Permutations | Differ | One refused more | One refused less |
|---|---|---|---|---|
| `project-manager` | 20 | 6 | 0 | 0 |
| `read-only-anomaly-2` | 2 | 2 | 1 | 1 |
| `read-write-unique-4` | 3 | 2 | 0 | 0 |
| `receipt-report` | 210 | 66 | 64 | 0 |
| `referential-integrity` | 35 | 13 | 0 | 0 |
| `temporal-range-integrity` | 20 | 6 | 0 | 0 |
| `total-cash` | 20 | 6 | 0 | 0 |
| `two-ids` | 90 | 14 | 14 | 0 |
| `update-conflict-out` | 2 | 2 | 0 | 0 |

Where as many are refused, it is at `COMMIT` and not at the statement before, the other of the two, or with `40001` for a key that was taken
since the snapshot where Postgres has `23505`.

## Planted faults that no test notices

Of 12 in the store's part two change what is asked for and no answer: a `READ ONLY` transaction whose reads are asked about, or made alone.
One is caught again by the engine, which makes the reads of SSI alone whatever the store says. One is not covered:
a commit's patience that begins anew with every outcome it waited for.
