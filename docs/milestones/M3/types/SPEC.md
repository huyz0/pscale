# M3 part: the built-in types and functions

Part of [M3](../SPEC.md); owns AC-200..229.

## Serves

FR-T1 (the built-in types, text and binary), FR-T3 (the function and operator library), FR-T6 (time
zones and output formats), FR-Q1 (the statistical and ordered-set aggregates), NFR-C4
(differential testing against Postgres), NFR-L7, OQ-53, OQ-66.

## Delta

The binder resolves every name against Postgres 17's own catalog, so what is missing is below it: the
executor runs ten types, ten functions and eight aggregates. This part fills in the rest of FR-T1 and
FR-T3, group by group, each usable from psql when it merges. Decision OQ-66 has the shape.
- **Types** (`pscale-exec` `types`, `batch`, `row`, `scalar`): `float4`, `char(n)`, `bytea`, `uuid`,
  `oid`; `time`, `timetz`, `timestamptz`, `interval`; arrays of every type; `json`, `jsonb`; `inet`,
  `cidr`, `macaddr`, `macaddr8`, `bit`, `varbit`, `money`, `name` and `"char"`. Each has its row
  value, its key encoding (`pscale-catalog`), and both wire formats (`pscale-gateway`).
- **Functions**: a table from `pg_proc` OID to a batch kernel. Operators and casts reach the same
  table through `pg_operator.oprcode` and `pg_cast.castfunc`. The dense kernels that exist stay.
- **Aggregates**: variance and regression, `string_agg`, `array_agg`, `json_agg` and its kin, the bit
  and `any_value` aggregates, `ORDER BY` inside an aggregate, ordered-set aggregates.
- **Functions in `FROM`**: `generate_series`, `unnest` and the other set-returning functions.
- Not here: enums, composites and domains (they need `CREATE TYPE`), ranges (FR-T2, v1.x), geometric
  types (FR-T5, v2), full-text types (M10), ICU collations, `numeric` past 38 digits (OQ-53), window
  functions, `WITH` and set operations (FR-Q1, FR-Q2: clauses, not types).

## Acceptance criteria

- AC-200: every type above reports Postgres 17's OID, `typlen`, typmod rules and `format_type` name;
  its row value round-trips for random values with nulls, and a truncated or corrupt one is `XX001`.
- AC-201: text input and output: for each type, recorded Postgres 17 answers over valid, invalid and
  edge inputs match, value or SQLSTATE and message; `real` output matches Postgres's for 1,000,000
  random bit patterns in a live run.
- AC-202: comparison, hashing and sorting follow the type's btree and hash classes: `char(n)` ignores
  its padding, `NaN` is one value above every number, intervals compare by span. For each type a
  recorded order of edge values matches, equal values hash alike, and the key encoding of AC-92
  orders random values as the comparison does and decodes to an equal one.
- AC-203: casts: for every pair of these types, each `pg_cast` row and each I/O conversion Postgres
  allows gives its recorded value or error, in assignment, implicit and explicit context.
- AC-204: over the wire each type is sent and taken in text and in binary with Postgres's bytes, and
  as a parameter (`crates/gateway/tests/oracle/`).
- AC-205: every function in `pg_proc` that FR-T3 names runs, or is refused with `0A000` and listed
  with its reason in `functions.tsv` or `differences.toml` in `crates/sql/tests/oracle/`. For each one
  that runs, recorded Postgres answers over edge and random arguments match.
- AC-206: a kernel over a batch with nulls and a random selection equals the same function called one
  row at a time, and raises only for selected rows.
- AC-207: aggregates: random groups match recorded Postgres answers for each new aggregate, exactly
  for `numeric` and to 1e-12 relative for floats.
- AC-208: time zones: `timestamptz` input, output, casts and arithmetic match Postgres 17 under at
  least six `TimeZone` settings, over instants on both sides of each zone's changes from 1900 to 2100.
- AC-209: Postgres's regression files for these types and functions run through the server (AC-101):
  `float4`, `char`, `uuid`, `oid`, `time`, `timetz`, `timestamptz`, `interval`, `horology`, `arrays`,
  `json`, `jsonb`, `regex`, `inet`, `macaddr`, `bit`, `money` and `name`; floors only rise, and every
  statement that differs is in `known.tsv` with its reason.
- AC-210: bounds: a function whose result is not bounded by its input (`repeat`, `lpad`,
  `generate_series`, `string_agg`, `array_agg`) checks its size before allocating: `54000` past 1 GiB
  a value, `53200` past the query's budget. A batch whose computed strings (padded `char(n)`, long
  constants) do not fit in the budget together runs in pieces in a select list or a
  filter, and is `53200` as a group, sort or join key or an aggregate's argument.
- AC-211: performance, below. AC-212: `pscale-exec` holds 95% line coverage, and `cargo mutants` over
  the files this part adds leaves every survivor listed in VERIFIED.md with its reason, or killed.

## Test plan

AC-200, AC-202: property tests against the scalar comparison, and an order recorded from Postgres;
a hash that keeps the padding of a `char(n)` fails them. AC-201, AC-203, AC-205: one fixture per group
under `crates/exec/tests/fixtures/`, recorded from Postgres 17.12, compared without it. AC-204: the
gateway's oracle transcripts. AC-206: a proptest over every entry of the function table, so a new
entry is tested without writing a test. AC-207: `tests/agg_vs_pg.rs` grows the aggregates. AC-208: a
recorded fixture and a live run. AC-209: files copied unchanged. AC-210: tests at each limit and one
past it.

## Request budget

None: no object-store request.

## Performance budget

Hot paths: comparison, arithmetic and aggregation over the new fixed-width types, the string and date
functions, `jsonb` field access, regular expression matching. `benches/kernels.rs` has a benchmark per
kernel shape and per function family, with allocations per batch (0 per value for fixed-width and
string results), and `benches/funcs.rs` one per kind of function; `scripts/exec-funcs-vs-pg.sh` runs the
same calls over 10⁶ rows on Postgres 17. Each is ≥ 1× Postgres, goal 2×.

## Risks

- Float functions come from the platform's libm in Postgres and from Rust's std here (the same libm
  on Linux/glibc, but `cbrt`, which Rust rounds correctly and glibc does not). The last digit changes
  with the C library, so AC-205 compares floats to 1e-15 relative.
- Time zone rules change: the zone data is pinned to one IANA release, which must be the one the
  recorded Postgres used, or AC-208 compares two histories.
- A regular expression engine that backtracks can be made to run for hours. The engine must be
  linear, or bounded by the statement's timeout.

## Tasks

M3.100 this spec, `float4`, `char(n)`, `bytea`, `uuid`, `oid`. M3.101 the function table; math, string,
`bytea` and hash functions. M3.102 variance, regression, bit and `any_value` aggregates. M3.103 `time`,
`timetz`, `timestamptz`, `interval` and time zones. M3.104 date and time functions, named
arguments and defaults; then volatile functions, `to_char` and its inverses. M3.105 arrays, `ANY` and `ALL`, `array_agg`, `string_agg`. M3.106 functions in `FROM`. M3.107
`json` and `jsonb`. M3.108 regular expressions. M3.109 the network, bit string, money and name types.
M3.110 `erf`, and roots, powers and logarithms of `numeric`; `GREATEST`, `LEAST`, Unicode normal forms;
aggregates `WITHIN GROUP`; settings, `pg_sleep` and `uuidv7` (FR-W11); performance, mutation sweep, VERIFIED.md.
