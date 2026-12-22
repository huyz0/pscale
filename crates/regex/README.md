# pscale-regex

Postgres 17's regular expressions: `Regex::new` reads a pattern, `Regex::search` binds it to a text, and
`Search::is_match` and `Search::find` say whether and where it matches, with its groups.

- `lex.rs`, `parse.rs`: Postgres's syntax (`regc_lex.c`, `regcomp.c`): advanced, extended and basic
  expressions, embedded options, the preference of each part for long or short matches.
- `lang.rs`, `nfa.rs`: what each part matches, as one program of instructions they all share.
- `chars.rs`: sets of characters, and the classes they divide all characters into.
- `dfa.rs`: the automata, built as a text is read, kept from text to text and bounded in memory.
- `find.rs`: the search, and the groups in a match (`regexec.c`).

It keeps what it learns from a text, so one `Regex` for all rows of a query is what makes it fast. It grows
to about 256 KiB of states between searches; `Regex::size` says how much it is now, for a budget.

Decision: [OQ-66](../../docs/decisions.md). Requirement: FR-T3. Spec:
[types](../../docs/milestones/M3/types/SPEC.md) M3.108.
