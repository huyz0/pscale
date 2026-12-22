# pscale-wire: notes for agents

- Layer 7. Depends on `pscale-crypto` and `pscale-float` and nothing else of pscale: no Raft, no SQL. The gateway
  implements `Service` and `Session` over the SQL engine; this crate never names them (OQ-51).
- The wire owns startup, authentication, statement and portal maps, error recovery, pipelining
  and `ReadyForQuery`. The engine owns SQL, parameter decoding, results and transaction status.
- Postgres 17 is the oracle. A change to what the front end sends must keep every transcript in
  `tests/oracle/` equal, or be re-recorded against a live Postgres 17 with
  `scripts/wire-oracle.sh --record`, never edited by hand.
- Every length a peer declares is checked against a bound before a byte is buffered for it.
- `src/net.rs` is the only file that spawns tasks or reads OS entropy (`scripts/nondeterminism-files.txt`).
- Hot paths: `rows.rs` (DataRow encoding) and the extended-query round trip in `extended.rs`.
  Benchmarks in `benches/wire.rs` assert 0 allocations; keep them at 0.
