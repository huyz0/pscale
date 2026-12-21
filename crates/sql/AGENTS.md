# pscale-sql: notes for agents

- Postgres 17 is the oracle: `tests/oracle.rs` checks fixtures recorded from it. To change
  behaviour, add the statement to a corpus, re-record (`scripts/pg-oracle.py record`, server from
  `scripts/pg17-build.sh start`), then make the binder agree.
- Refuse with `0A000` naming the feature only where Postgres accepts the statement; each refused
  feature is a row of `tests/oracle/differences.toml`.
- Port Postgres's tests with its logic: `tests/oracle/regress/` comes from its regress suite
  (`pg-oracle.py regress`); extend the file list when porting more.
- Messages and SQLSTATEs are Postgres's word for word; read its `parse_*.c` first.
- `unknown` literals convert at execution start (OQ-52), so Postgres's parse-time class 22
  errors happen at execution here.
- No other crate sees `pg_query`'s AST; never depend on the Raft log or storage.
- No AST or bound-subtree clone per nesting level: the depth corpus nests 3,000 subqueries.
- `src/pgcat/*.tsv` are generated; never edit them.
