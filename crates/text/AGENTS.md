# pscale-text: notes for agents

- Layer 0, no dependency. Text is UTF-8, places bytes. Under the `C` collation, the only one there is,
  every character past ASCII is a letter and only ASCII letters have a lower case.
- Postgres 17 is the oracle, its quirks too. After a change to the parser, the runtime or the generator, record
  100,000 cases of new seeds with `scripts/text-oracle.py` into a directory, with `ANY_LICENCE=1`, and name it in
  `PSCALE_TEXT_CASES`.
- Never edit `src/stem/lang`: change `scripts/snowball.py` and run it. It needs the compiler, so no check runs it.
- Words in `tests/oracle` come from lists under Snowball's licence or are made up. Some of its lists are GPL or
  CC BY-SA: no word of those goes in (the script sees to it).
- One token can take time in the square of the text's length, in Postgres too, and memory in proportion to it. Whoever
  reads a text that a client gave passes a `Watch`, which refuses either. Hosts in hosts are followed 200 deep.
- Hot path: once for each row written or, without an index, read. `benches/text.rs` asserts that nothing is
  allocated; `scripts/text-vs-pg.sh` fails above half of the instructions of Postgres's `parsetext`.
