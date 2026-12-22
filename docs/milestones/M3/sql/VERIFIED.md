# M3 part verified: SQL parser, binder, planner and plan cache

Evidence per acceptance criterion, on 4 shared cloud cores: instruction counts are callgrind's,
times provisional. The oracle is Postgres 17.12 (scripts/pg17-build.sh), recorded by
`scripts/pg-oracle.py record`; each fixture in crates/sql/tests/oracle/ carries its corpus's hash
and the server version, so a stale or non-17 fixture fails `cargo test -p pscale-sql` without a
Postgres. `scripts/gate.sh` passed on the final tree (2026-12-22).

- AC-30: `error_oracle` (the error corpus holds the syntax errors; no separate parse corpus)
  compares code, message, detail, hint and cursor position on all 382 of its
  cases, 45 of them `42601`; every other corpus statement parses as it did in Postgres.
  `syntax_errors_carry_code_and_position`, `parses_and_reports_cursor_positions`.
- AC-31: `depth_oracle` over 16 recorded cases (3 × `54001`, 2 × `42601` "memory exhausted")
  on a thread of the documented stack; `the_planning_stack_is_the_measured_need_doubled`,
  `long_chains_are_refused_and_separated_ones_are_not`,
  `a_separator_ends_only_its_own_bracket_level`.
- AC-32: `describe_oracle`, 401 statements; a `schema.table.column` reference reaches only an
  unaliased table of that schema, as in Postgres.
- AC-33: `error_oracle`, 382 statements, every required code present. Positions were compared
  only for `42601` until mutation testing showed the binder's placement went unchecked; all are
  compared now, and casts, operators, tests, CASE/COALESCE/VALUES mismatches, grouping errors and
  INSERT ... SELECT are placed as Postgres does (`nodes_are_placed_at_their_leftmost_part`).
- AC-34: `every_difference_row_is_met`, `sections_split_like_the_recorder` (144 rows);
  `statements_outside_the_binder_are_refused_by_their_command_tag`.
- AC-35: `operator_oracle`, 2,925 operator cases, positions included;
  `polymorphic_families_agree_as_postgres`, `candidates_are_chosen_as_func_select_candidate_does`,
  `io_casts_and_array_coercions_follow_the_catalog`. Mutation testing found and fixed `point`
  coercing to `float8[]` (Postgres: "cannot cast type point to double precision[]") and the
  message for a negative timestamptz precision.
- AC-36: `result_oracle`, 655 statements (605 SELECT, 2 VALUES, 21 INSERT, 18 UPDATE, 9 DELETE); the two
  listed differences (numeric past 38 digits; the init value's `21000`, each statement checked in
  Postgres with index and bitmap scans off) are named in the test support.
- AC-37: `executor_oracle`: the same corpus through `pscale-exec`; the statements not planned
  (11) and not run (56) are pinned in tests/oracle/not-planned.txt and not-run.txt, so a
  statement newly refused fails the test (`PSCALE_SQL_PIN=1` rewrites them).
- AC-38: `result_oracle` plans each statement under every `enable_*` combination and every join
  order of 2 to 4 relations.
- AC-39: `partitions_and_projections_agree`, `partitions_and_projections_agree_over_an_outer_join`:
  10,000 predicates, at least 90% checked.
- AC-40: `whole_primary_key_by_equality_is_a_point_get`,
  `index_prefix_equality_and_range_give_exact_bounds`, `otherwise_a_scan_with_the_filter_pushed_in`,
  `equi_joins_hash_unless_turned_off`.
- AC-41: `filters_move_below_joins_to_the_side_they_read`, `scans_read_only_the_columns_used`,
  `not_in_hashes_only_when_both_sides_are_never_null`,
  `outer_joins_keep_the_nullable_side_and_reduce_when_strict`,
  `every_strict_form_reduces_an_outer_join`,
  `filters_pass_through_sorts_limits_and_aggregates_into_their_inputs`,
  `cheap_conjuncts_run_first_and_ties_keep_their_order`, `every_qual_position_is_ordered`,
  `scan_filters_put_class_equalities_after_the_rest`,
  `an_uncorrelated_exists_is_an_init_value_and_a_correlated_one_a_join`.
- AC-42: `dynamic_programming_finds_the_brute_force_optimum`,
  `joins_follow_conditions_not_cross_products`, `twelve_relation_join_plans_every_join`,
  `joins_past_the_mask_width_keep_their_written_shape`, `a_forced_order_is_left_deep`;
  `cargo bench -p pscale-sql --bench plan` plans the 12-relation join in 137 µs (1.26M
  instructions), against 5 ms.
- AC-43: `constants_fold_at_plan_time`, the result corpus's `1 / 0` statements; gap: 4 left unplanned by Postgres under a false WHERE.
- AC-44: every describe, error and regress plan (`describe_oracle`, `error_oracle`,
  `regress_oracle`) and every result plan (`result_oracle`) is checked against its inputs'
  schemas and describe's types before any row is compared.
- AC-45: `assignment_to_a_length_limited_string_raises_or_drops_spaces`,
  `integer_literals_as_postgres_reads_them`; `result_oracle`'s 48 DML statements compare
  RETURNING rows and every table afterwards.
- AC-46: `mutated_literals_answer_as_fresh_plans`: each result statement and its literal
  mutations through the cache return the fresh plan's rows, tables or SQLSTATE, at least a third
  served by the normalised entry (`x > 1000 and x = 1 / 0` among them);
  `error_corpus_mutations_fail_as_fresh_plans`: the error corpus and its mutations, a cached plan
  raising a literal's conversion error at execution start. Pinning:
  `exact_then_normalised_then_pinned`, `literals_a_decision_compared_are_pinned`,
  `a_literal_compared_with_itself_still_varies`.
- AC-47: `no_lookup_crosses_a_key`, `a_key_disagreeing_with_the_session_in_any_part_is_refused`
  (each key part varied in turn), `literals_convert_under_each_executions_settings`,
  `backslash_strings_are_cached_by_their_exact_text`; the bound:
  `the_bound_holds_by_evicting_the_unused_first`, `a_budget_holds_exactly_what_fits`,
  `an_entry_counts_each_part_it_holds`, `a_long_literal_is_counted_each_time_it_is_held`.
- AC-48: `replans_only_when_a_table_it_reads_changes`, `a_changed_row_type_fails_as_postgres`,
  `a_changed_search_path_replans`, `versions_move_on_every_change`.
- AC-49: `scripts/model-check.sh` runs TLC on model/PlanCache.tla (TypeOK, NoStalePlan,
  OnePlanPerVersion) and its mutants KeyByVersion and CheckTables, each required to break
  NoStalePlan. Run 2026-12-21: 76,560 distinct states, no error; the mutants broke NoStalePlan
  at 508 and 2,010 states.
- AC-50: `mutated_statements_never_panic`: at least 100,000 mutated statements, more than 1
  in 50 binding, none panicking.
- AC-51: `cargo bench -p pscale-sql --bench plan`, plan/hit_point: 2.6K instructions per hit
  against Postgres 17's 55.9K per-statement parse, analyse and plan (0.05×), 223 ns, 1.0 heap
  allocation per hit (the parameter vector).
- AC-52: `cargo bench -p pscale-sql --bench plan`, misses through the cache: point 54.4K instructions against 55.9K (0.97×),
  join3_agg 289K against 743K (0.39×); join12 1.26M against 6.75M (0.19×).
- AC-53: `scripts/gate.sh` (cargo llvm-cov over nextest): pscale-sql 96.8% of lines (9,633, 312
  missed); the gate's floor is 95%.
- AC-54: `cargo mutants -p pscale-sql --test-tool nextest --timeout 60` in 8 shards: 1,887 viable
  mutants (745 unviable), 20 timeouts counted as caught; every survivor rerun on the merged tree,
  then tests added for the review, leave 129: 93.2% caught. [mutants.md](mutants.md) gives each
  survivor's reason. OPEN: 3 are not equivalences (two in the stored catalog's settle, one
  choosing greedy join search), so the criterion's "every survivor equivalent" is not yet met.
  Found and fixed: EXISTS as an init value, false filters, `schema.table.column`, USING, grouping
  error positions, DISTINCT ON.
- AC-55: `regress_oracle`: 35 files of Postgres 17's src/test/regress/sql ported by
  `scripts/pg-oracle.py regress`, 4,323 statements describing or failing as in Postgres 17.12,
  positions included; the file headers count 800 left out, none for a psql variable, all for
  objects of the suite the port cannot create (all 8 of delete.sql's).
