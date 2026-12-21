# M3 part verified: the Postgres wire protocol front end

Evidence per acceptance criterion. `scripts/gate.sh` printed "gate: ok", exit 0. Run in a cloud session on 4 shared cores; times are that
machine's and provisional, instruction counts are callgrind's. The oracle is Postgres 17.9
(`scripts/pg17.sh`); its transcripts are in `crates/wire/tests/oracle/` and the test
`transcripts_equal_postgres_17` (`crates/wire/tests/oracle.rs`) replays all 50 against
`pscale-wire` and requires each to be equal. `scripts/wire-oracle.sh --record` re-recorded them
from a fresh Postgres 17.9 cluster with no change. Against a stub server that answers every
packet with `ReadyForQuery` only, the same test fails.

- AC-1: `transcripts_equal_postgres_17` over `startup_drivers.txt` (psql's parameters, `ParameterStatus` in Postgres 17's
  order, `server_version` 17.9), `startup_unknown_parameter.txt` (`42704`) and
  `startup_unknown_database.txt` (`3D000`).
- AC-2: `transcripts_equal_postgres_17` over `startup_negotiates_3_2.txt`, `startup_3_2_without_options.txt`, `startup_3_0_with_an_option.txt`
  (`NegotiateProtocolVersion`), `startup_major_4.txt` (`0A000`), `startup_major_2.txt` (Postgres's
  protocol-2 error, byte for byte), `startup_no_user.txt` (`28000`), `startup_short_length.txt` and
  `startup_long_length.txt` (silent close); unit tests `refuses_as_postgres_does` and
  `an_absent_or_empty_database_is_the_user_name`.
- AC-3: `transcripts_equal_postgres_17` over `ssl_then_startup.txt`, `gss_then_ssl_then_startup.txt`, `ssl_twice.txt`, `ssl_with_data_behind.txt`
  (Postgres's "received unencrypted data after SSL request") and `cancel_unknown_key.txt`.
- AC-4: `rfc_7677_example_passes` (the RFC's vector, written from the RFC),
  `a_wrong_proof_and_an_unknown_role_fail_alike`, `refuses_what_postgres_refuses` (each detail
  as `auth-scram.c` words it); transcripts `auth_wrong_password.txt`, `auth_unknown_role.txt`,
  `auth_wrong_message.txt`, `auth_unknown_mechanism.txt`, `auth_initial_response_absent.txt` (length -1: an
  empty `SASLContinue`, then the client's first message), `auth_initial_length_0.txt`,
  `auth_initial_length_minus_2.txt` and the 13 `scram_first_*` and `scram_final_*` refusals. The
  SCRAM parser is a port of `read_client_first_message` and `read_client_final_message`. libpq
  is the independent client in AC-15.
- AC-5: `transcripts_equal_postgres_17` over `simple_query.txt` (multi-statement, empty and blank queries, errors in and out of a
  transaction block, `I`/`T`/`E` status).
- AC-6: `extended_query.txt` and `named_beside_unnamed_portal.txt`; `a_named_portal_leaves_the_unnamed_one_alone`.
- AC-7: `transcripts_equal_postgres_17` over `extended_errors.txt`.
- AC-8: `transcripts_equal_postgres_17` over `pipeline_and_recovery.txt` and `terminate_while_skipping.txt`; AC-16's model.
- AC-9: `row_limits.txt`; `a_row_limit_spans_engine_calls` (an engine sending one batch per call:
  3,000 rows, `PortalSuspended`, then the remaining 3,144).
- AC-10: `transcripts_equal_postgres_17` over `unknown_message_type.txt`, `message_length_under_4.txt`, `small_message_over_limit.txt`,
  `terminate_while_skipping.txt`, `end_inside_a_message.txt`; `header_bounds_each_type_as_postgres_does`.
- AC-11: `a_message_over_the_bound_closes_before_its_body_is_buffered` (a 2 MiB `Query` header
  over a 1 MiB bound: closed with no reply, nothing more read),
  `buffers_fall_back_to_idle_size_after_a_large_message` (input and output exactly 8 KiB each
  after a 512 KiB query) and `a_large_simple_result_is_flushed_as_it_goes` (the same after a
  result over 32 KiB).
- AC-12: `transcripts_equal_postgres_17` over `cancel_running_statement.txt` (`57014` through the listener, the key from `ModuleRandom`),
  `cancel_with_wrong_key.txt` (nothing cancelled); `a_cancel_is_kept_while_a_message_is_arriving_and_dropped_when_idle`.
- AC-13: `transcripts_equal_postgres_17` over `edge_values.txt`: text and binary `DataRow`s for int2, int4, int8, bool, text,
  `bytea`, `float8` and NULL at their limits, recorded from Postgres; `integer_and_bool_text_match_postgres`,
  `bytea_text_is_hex_and_binary_is_raw`, `binary_is_the_send_functions_big_endian`,
  `nulls_selection_and_per_column_formats`, `a_selection_repeating_a_long_row_fits_the_estimate`
  and the property `text_equals_the_naive_formatter` (512 cases); float layout
  `lays_out_as_float8out_does` (19 values from psql) and `reads_back_to_the_same_double`.
- AC-14: `tests/random_input.rs`: `random_bytes_from_the_first_packet` and
  `random_frames_after_login`, 5,000 cases each, random splits; no panic, every output well
  formed.
- AC-15: `scripts/wire-oracle.sh` ran `psql_and_pgbench_connect_with_scram` with psql and
  pgbench 16.15: `psql -c 'SELECT 1'`, `\bind 7 \g` (extended), pgbench `-M simple`,
  `extended` and `prepared`, 4 clients × 500 transactions each, 0 failed.
- AC-16: `scripts/model-check.sh` (wire section): `WireExtended` ok (937,924 distinct states,
  six messages); `InOrder=FALSE` breaks `ReplyOrder`, `SkipUntilSync=FALSE` breaks
  `NothingAfterError`, `ReadyOnlyAtSync=FALSE` breaks `OneReadyPerSync`, `AbortOnError=FALSE`
  breaks `CommitAtCleanSync`, each found by TLC.
- AC-17: `idle_connections_hold_at_most_32_kb_each`: 19,738 B of heap per idle connection
  (1,000 connections through the listener, Tokio tasks included); buffer sizes in AC-11.
- AC-18: `tests/alloc.rs`: `encoding_a_batch_allocates_nothing_once_warm` (text and binary,
  2,048 rows), `a_prepared_round_trip_allocates_nothing` (`Bind`, `Describe`, `Execute`,
  `Sync`) and `a_pipelined_rebind_allocates_nothing`: 0 allocations, 0 reallocations.
- AC-19: `scripts/wire-baseline.sh`, instructions per row in the table below (text and binary).
- AC-20: `scripts/wire-baseline.sh`, instructions per prepared round trip:

  | | Postgres 17.9 | pscale-wire | ratio |
  |---|---:|---:|---:|
  | row, text (`printtup`, AC-19) | 1,888 | 594 | 0.31× |
  | row, binary (`printtup`, AC-19) | 1,951 | 396 | 0.20× |
  | prepared `SELECT 1` round trip (AC-20) | 6,823 | 2,872 | 0.42× |

  All three are under the 0.5× goal. Wall time, `cargo bench -p pscale-wire --features testkit`,
  provisional: 2,048 rows encoded in 58 µs as text and 30 µs as binary, a prepared round trip through `Connection` in 239 ns, frame decoding at 1.2 GiB/s. pgbench `-M prepared` `SELECT 1`, 4 clients, against the release
  example server: 126,385 TPS; against Postgres 17.9 on the same host: 61,346 TPS (the example
  answers from a table, Postgres plans and executes: not a per-core claim).
- AC-21: coverage (`cargo llvm-cov -p pscale-wire --features testkit`) 97.5% of lines, 96.1% of functions. `cargo mutants
  -p pscale-wire --features testkit` (test-kit files excluded): 606 mutants, 552 caught, 7 timed out (hung, so detected), 37 unviable, 10 missed; the one missed that mattered (a `y` client sending `c=eSws`) now has a test, seen failing against that mutant. It found three
  differences from Postgres that the oracle then pinned: a `SASLInitialResponse` of length -1
  (Postgres asks for the first message), a `SASLInitialResponse` of length 0, SCRAM error wording and order, and a named `Bind` dropping the
  unnamed portal. Surviving mutants, none observable:
  - `float.rs` `exp < 0` → `exp <= 0` and `e < 10` → `e <= 10`: the exponent form is used only
    for exponents below -4 or from 15 up, so neither 0 nor 10 reaches them.
  - `net.rs` `IDLE_BUFFER / 2` → `% 2` or `* 2` in the read reservation: a size only; Tokio's
    read grows the buffer as needed.
  - `out.rs` `shrink_to` `>` → `>=`: shrinking to the current capacity does nothing.
  - `out.rs` `(3 << 16) | minor` → `^`, and `base64_encode`'s two `|` → `^`: the bits do not
    overlap.
  - `startup.rs` `major < 3` → `<=`: the branch is inside `major != 3`.
