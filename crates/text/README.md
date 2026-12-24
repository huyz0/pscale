# pscale-text

Postgres 17's text search: `Configuration::read` takes a text and gives its tokens, one by one, with the lexeme
that the configuration's dictionary makes of each, or that it is a stop word.

- `parser.rs`: the default parser (`wparser_def.c`), which cuts a text into tokens of 23 kinds.
  `parser/states.rs` is its state machine, item by item; `parser/table.rs` looks the items up by state and
  character.
- `dictionary.rs`: the dictionaries `simple` and `<language>_stem`, the 29 configurations, and the reader.
- `stem.rs`, `stem/lang/`: Snowball's algorithms for 28 languages, written by `scripts/snowball.py` from what
  Snowball's own compiler gives at the version Postgres 17 uses. `stem/env.rs` is the runtime under them.
- `stop/`: Postgres's lists of stop words.
- `vector.rs`, `vector/`: values of `tsvector`, in Postgres's own layout, and what makes and changes them;
  `build.rs` is `to_tsvector`. The same content always gives the same bytes.
- `query.rs`, `query/`: values of `tsquery`, in a layout of this crate, the four ways to read one, and what
  combines them.
- `search.rs`, `stack.rs`, `steps.rs`: whether a vector has what a query asks for (`@@`). `rank.rs`: `ts_rank` and `ts_rank_cd`.
- `qsort.rs`: Postgres's sort, as the order of equal places and words shows in results.

A `Room` or `Builder` that is used again makes reading a text free of allocations. No function calls itself, so a
deep query needs no stack.

`COPYING` is Snowball's licence: it covers `src/stem/lang`, `src/stop` and the words in `tests/oracle`.

Decision: [OQ-93](../../docs/decisions.md). Spec: [text](../../docs/milestones/M10/text/SPEC.md), AC-100, AC-101,
AC-109, and the values behind AC-102 and AC-103.
