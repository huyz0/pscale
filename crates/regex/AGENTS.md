# pscale-regex: notes for agents

- Layer 0: no dependency but `memchr`. A text is UTF-8, places are bytes, and case and the named classes are
  those of the `C` collation.
- Postgres 17 is the oracle, its quirks too: a pattern with a back reference does not look for a match at the
  very end of the text again (`cfindloop`). `scripts/regex-oracle.py` records it; before changing the parser,
  the automata or the dissection, run 100,000 random patterns of new seeds through `PSCALE_REGEX_CASES`.
- A step of an automaton is over the character after a place, and tells whether a match ended before it: that
  is how `$`, `\M` and the like are settled. A step that depends on look-arounds is kept for each of
  their answers, and they are asked again each time.
- The crate's unit tests build with 2 KiB of states, so that they are forgotten all the time, and run the
  recorded cases again that way.
- Recursion follows groups in groups and is bounded by `DEEPEST`; a debug build needs about 3 KiB a level.
- Hot path: one search per row. `benches/regex.rs` asserts that a pattern that knows its texts allocates
  nothing; `scripts/regex-vs-pg.sh` runs the same on Postgres.
