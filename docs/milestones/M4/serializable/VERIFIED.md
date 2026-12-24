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
- AC-67: measured, see below. OBSERVED-NOT: a transfer costs 1.05 times the CPU of two Postgres servers with one client, and is to cost at most as much (0.95 with 8); and beside scans of more than some
  40,000 rows at this level a commit in one group at a lower one costs 1.5% more, not 1%, and an allocation a row. The rest holds. The wait's bound: `a_commit_does_not_wait_for_ever_for_the_outcome_of_another`.
- AC-68: of the 378 faults of `cargo mutants` that compile (585 listed) in what this part and the wait for the clocks (AC-59) changed, 366 are noticed or gone; the other 12 are explained below.
- AC-69: `a_write_of_a_locked_row_is_not_waited_for` at each level and `a_row_changed_since_the_snapshot_fails_only_its_write`, on simulated links. `tests/oracle/snapshots.txt`, recorded from Postgres 17.12, in `sessions_answer_as_postgres_does`
  over one group and over three: 453 steps, of which three are listed as different, for the order of two messages after a `DROP TABLE`. Six faults planted (the snapshot after the lock, in either kind of group;
  an old look kept; a changed row locked ahead; a row taken as locked that is not; a read-only transaction let through) are all noticed. That the gateway takes this way at these levels, and not the one before, only the cost of a transfer shows: no test counts its messages.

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

## What it costs

Provisional: one shared cloud host, whose speed varies by a third.

- **Lower levels** (callgrind, `PSCALE_TXN_LOOP` and `PSCALE_SPREAD_LOOP`, before this part and after it): a commit in one group 12,464 and 12,573 instructions (0.9% more), one over two
  groups 0.2% more, and 0.1% more again beside transactions at SERIALIZABLE that read two rows there (`PSCALE_SPREAD_LEVEL=beside`). Beside one that reads more than some 40,000 rows
  of a memtable each write is noted, at most 4,096 after the last such read: some 200 instructions and one allocation a row, 0.4% of a commit over two groups and 1.5% of one in one
  group. That has no setting: those 4,096 writes pay together no more, about, than the notes save the look at `COMMIT` of that one reader (0.3 ms of 0.77 for 100,000 rows). Otherwise no budget of allocations in
  `crates/txn/benches` changed.
- **The look at `COMMIT`** (`benches/spread.rs`, `txn_serial`): after a scan of 100,000 rows with 1,000 changed outside 0.05 ms, 1/28 of the scan. It took 0.77 ms, half of the scan, while it
  went through all rows; now a memtable of which so much is read at this level notes the last 4,096 keys committed, or 256 KiB of them. With more changed since the snapshot it goes through
  all rows as before.
- **A commit over two groups that read a row in each** costs their leaders 22% more instructions than one at READ COMMITTED that only writes (295,000 for both, with the seal and the log).
- **A transfer** (`PSCALE_LEVEL=serializable scripts/transfer-vs-pg.sh`), CPU µs of all servers, best of three rounds:

  | Clients | pscale | two Postgres servers | Transfers/s of each |
  |---|---|---|---|
  | 1 | 408 | 388 | 1,583, 1,196 |
  | 8 | 434 | 456 | 5,321, 4,508 |

  Before a write by key took one round trip at this level (AC-69) it was 590 against 372 and 582 against 480, and when this part was first measured 958 against 420 and 743 against 496. In turns on one build, medians: 441 at SERIALIZABLE, 433 at REPEATABLE READ and 420 at READ
  COMMITTED with one client, 449, 421 and 418 with 8: the look and the hold are what is left between the levels.

- **In each other's way** (`scripts/contend-vs-pg.sh`), median of three rounds. Postgres is one server, which needs no two-phase commit:

  | Load | Commits/s | Refused for each | p50, p99 ms |
  |---|---|---|---|
  | 8 clients read one of 16 pairs of rows and update one of the two | 2,904 (Postgres 6,728) | 0.295 (0.361) | 2.17, 11.6 (0.92, 4.8) |
  | 8 clients read one row and update one of their own in each group | 3,292 (8,446) | 0.071 (0.000) | 2.27, 4.8 (0.87, 2.2) |
  | the update of that row, 20 ms after the last | 38 (48) | 0 (0) | 4.45, 30 (0.78, 12) |
  | one client reads in one group and updates in the other | 1,162 (2,398) | 0 | 0.79, 2.0 (0.37, 1.0) |
  | the same at REPEATABLE READ, where the first has no part in the commit | 1,271 (2,712) | 0 | 0.69, 1.6 (0.33, 0.9) |

  The last two say what the append in a group only read adds: 14% of the time, under OQ-79's fifth. The second is over its 5%: see there.

## Planted faults that no test notices

Of 13 in the store's part two change what is asked for and no answer: a `READ ONLY` transaction whose reads are asked about, or made alone.
One is caught again by the engine, which makes the reads of SSI alone whatever the store says. One is not covered:
a commit's patience that begins anew with every outcome it waited for.

Of those that `cargo mutants` lists, in the lines changed since before this part:

| Where | Fault | Why nobody notices |
|---|---|---|
| `Reads::covers_any`, `WriteSet::has_any` (4) | the longer of two lists is gone through, or either if they are as long | the answer is the same; it only takes longer |
| `Reads::join`, `+` to `*` in what a joined range frees | an estimate: the caller counts anew and joins again while it is too much | the bound holds, by more rounds |
| `Limit::is_past`, `>` to `>=` | a range that ends where the other does is put in again | with the same end |
| `Reads::from_ranges`, `<` to `<=` for two starts | two ranges with one start | the second is refused anyway: the first reaches it |
| `Engine::waits_as`, `<` to `<=` | one as old as itself, with the same decider | that is the transaction itself, which is not asked about |
| `Shared::note_due` (3) | a microsecond or two too early, or a wake for a time that is known | the thread finds nothing to show and looks again |
| `Store::serve_part`, `&&` to `\|\|` | below SERIALIZABLE too the part is asked after a read what it holds | the same answer, for one more look |
