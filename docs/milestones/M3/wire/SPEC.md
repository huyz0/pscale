# M3 part: the Postgres wire protocol front end

Part of [M3](../SPEC.md); owns AC-1..29.

## Serves

FR-W1 (protocol v3: simple and extended query, binary formats, pipelining, portals), FR-W3
(SQLSTATEs and error fields the front end raises), FR-W4 (startup parameters), FR-W6
(`server_version`), FR-S1 (SCRAM-SHA-256), NFR-S3 (memory per idle connection), NFR-L7 (wire
codec), OQ-24, OQ-51.

## Delta

Design: [architecture §4](../../../architecture.md) (gateway, layer 7), decision OQ-24, and OQ-51
for what this part decides.
- New crate `pscale-wire` (layer 7). It depends on `pscale-crypto` (SCRAM) and nothing above
  layer 1: no Raft, no SQL. The protocol is a sans-I/O `Connection`: bytes in, bytes out, and
  calls into the `Service` and `Session` traits that the gateway implements over `pscale-sql`
  and `pscale-exec` later. Statement and portal maps, error recovery, pipelining and `ReadyForQuery` belong to the
  wire; parsing, planning, parameter decoding, results and the transaction status belong to the
  engine. The engine also learns every `ERROR` the client is sent (`error_sent`, so an error the
  wire raises aborts the transaction as Postgres's does), revalidates a statement at `Describe`,
  answers for SQL cursors, which share the protocol's portal names, and is told each session's
  process id.
- Its decoders are ported from `pgprox-proto` (same owner, Apache-2.0), not taken as a
  dependency (OQ-51): a server needs every frontend message decoded and every backend message
  encoded, where a proxy forwards most of them opaque.
- Results reach the wire as Arrow-shaped column batches (values plus an LSB-first validity
  bitmap; variable-length as `n + 1` u32 offsets and bytes; an optional selection vector), the
  executor's layout, so a batch is encoded as `DataRow`s with no intermediate row.
- A Tokio listener (`net`, the one file of this crate on the determinism list) runs one task per
  connection, so psql, pgbench and drivers can be pointed at a test engine now.
- Postgres 17.12 from `scripts/pg17.sh` is the oracle (17.9 until OQ-51's move). Conversations are recorded from it as
  normalised transcripts in `crates/wire/tests/oracle/`; the test replays each against
  `pscale-wire` with a test engine and compares, and `scripts/wire-oracle.sh` re-records them
  against a live Postgres 17 and fails on any drift.
- Not here, later tasks of this part: TLS (rustls on aws-lc-rs) and direct TLS, JWT in the
  password field, `CopyIn`/`CopyOut`, protocol 3.2's longer cancel keys (Postgres 17 negotiates
  3.2 down to 3.0, and this part does the same), cancel across nodes (FR-W2). Admission is
  task M3.5 (NFR-S3, NFR-O7): a connection cap refusing with
  `53300` and an authentication timeout, Postgres's `max_connections` and
  `authentication_timeout`; until then an unauthenticated idle socket holds about 20 KB.

## Acceptance criteria

- AC-1: A 3.0 startup with the parameters psql, pgbench and pgJDBC send (`user`, `database`,
  `application_name`, `client_encoding`, `DateStyle`, `TimeZone`, `extra_float_digits`,
  `options`) gets, after authentication, the same `ParameterStatus` names in the same order as
  Postgres 17, then `BackendKeyData` and `ReadyForQuery('I')`; `server_version` is `17.12`. The
  wire hands every parameter to the engine, which accepts or refuses it; the test engine refuses
  an unknown one with `42704` as Postgres does. Transcripts equal Postgres 17's.
- AC-2: A 3.x startup with x > 0 or with `_pq_.` options gets `NegotiateProtocolVersion` naming
  3.0 and the unrecognised options, as Postgres 17 sends it; a major version above 3 gets FATAL
  `0A000`, one below 3 Postgres's protocol-2 error, and a missing `user` FATAL `28000`; a startup length under 8 or over 10,000
  bytes closes the connection with no reply. Transcripts equal Postgres 17's.
- AC-3: `SSLRequest` and `GSSENCRequest` are answered `N` and the startup continues on the same
  connection; a `CancelRequest` with an unknown key closes the connection with no reply.
- AC-4: SCRAM-SHA-256 (RFC 5802, RFC 7677): the right password authenticates and the server
  signature verifies at the client; a wrong password and an unknown user both get Postgres's
  `28P01` FATAL with the same message; a client asking for channel binding without TLS is
  refused; a malformed client message is refused with `08P01`. The RFC 7677 test vector passes.
- AC-5: Simple query: `RowDescription`, `DataRow`s, `CommandComplete` per statement; an empty or
  blank query gives `EmptyQueryResponse`; an error stops the rest of a multi-statement query and
  `ReadyForQuery` carries the engine's status (`I`, `T`, `E`); transcripts equal Postgres 17's.
- AC-6: Extended query: `Parse`, `Bind`, `Describe` of a statement (`ParameterDescription`, then
  `RowDescription` or `NoData`) and of a portal (with the bound result formats), `Execute`,
  `Close`, `Sync`, unnamed statement and portal replacement; transcripts equal Postgres 17's.
- AC-7: Protocol errors as Postgres 17 raises them: a duplicate named statement `42P05`, an
  unknown statement `26000`, an unknown portal `34000`, a parameter or format count mismatch
  `08P01`; `Close` of an absent name still answers `CloseComplete`; `Describe` of a statement or
  portal returning rows in a failed block `25P02`, before any reply.
- AC-8: After an error in the extended protocol every message up to `Sync` is discarded, and
  each `Sync` gets exactly one `ReadyForQuery`; `Flush` sends pending output with no
  `ReadyForQuery`; a pipeline of N `Parse`/`Bind`/`Execute` before one `Sync` answers in order.
- AC-9: `Execute` with a row limit returns that many rows and `PortalSuspended`, and the next
  `Execute` resumes the same portal; transcripts equal Postgres 17's.
- AC-10: An unknown message type gets Postgres 17's FATAL `08P01`; a declared length under 4,
  and a `Sync`, `Flush`, `Terminate`, `Describe` or `Close` over Postgres's small-message limit
  (10,000 bytes), close the connection with no reply, as Postgres does; `Terminate` and end of
  input inside a message close with no reply. Transcripts equal Postgres 17's.
- AC-11: A message declared over `max_message_bytes` (default 64 MiB, a constructor bound until
  the settings store exists) closes the connection with no reply, as Postgres does past its own
  1 GB limit, before any byte of its body is buffered; the connection's input and output buffers
  fall back to ≤ 8 KiB after a larger message. A message over 8 KiB first reserves its length
  from a node budget the listener's connections share, and is refused with FATAL `53200` when the
  budget cannot cover it; the bytes return when the buffer is idle or the connection ends.
  Pending output is written once it reaches 32 KiB, after any message.
- AC-12: A `CancelRequest` carrying a session's process id and secret key (from the module's
  `SecureRandom`) on another connection cancels that session's running statement with `57014`;
  any other key cancels nothing. A cancel that arrives before a message is read in full is
  dropped, as Postgres drops one at the end of `ReadCommand`.
- AC-13: `DataRow` text output for `int2`, `int4`, `int8`, `bool`, `text`, `bytea` (hex) and
  NULL, and binary output for the same types, equals Postgres 17's bytes for a fixed set of edge
  values (recorded) and a naive formatter on random values (property); a selection vector
  encodes only its rows, in its order.
- AC-14: Random byte streams fed to `Connection` in random splits never panic, and every output
  is a sequence of well-formed backend messages (property, 10,000 cases).
- AC-15: psql (libpq) and pgbench, version 14 or newer, connect over TCP with SCRAM to the
  example server, run simple and extended (`-M prepared`) statements and disconnect cleanly.
- AC-16: A TLA+ model (`model/WireExtended.tla`) of a pipelined extended-query exchange with
  errors checks that replies keep request order, each `Sync` gets one `ReadyForQuery`, nothing
  is executed between an error and the next `Sync`, and an implicit transaction commits only at a
  `Sync` with no error; each rule turned off makes TLC find a violation.
- AC-17: 1,000 idle connections through the listener, after startup and with no prepared
  statement, hold ≤ 32 KB of heap each (counting allocator, listener and Tokio task included),
  and their buffers are at their idle size (NFR-S3).
- AC-18: Allocation counts asserted in tests: 0 per 2,048-row batch encoded once the output
  buffer has grown, and 0 per `Bind` + `Describe` + `Execute` + `Sync` round trip (what libpq
  sends for `PQexecPrepared`) of a named statement in the wire with a constant engine.
- AC-19: `rows/encode_text_2048` and `rows/encode_binary_2048` execute ≤ 1.0× (goal 0.5×)
  Postgres 17's instructions per row for the same output, counted by callgrind on both sides:
  Postgres's side is `printtup`'s inclusive cost per row (output functions and `pq_send*`
  included, `secure_write` excluded) for the same table and columns, warm.
- AC-20: `session/extended_roundtrip` executes ≤ 1.0× (goal 0.5×) Postgres 17's protocol-layer
  instructions per `pgbench -M prepared` `SELECT 1` transaction, counted by callgrind: Postgres's
  share is `exec_bind_message` minus `PortalStart`, `exec_describe_portal_message`,
  `exec_execute_message` minus `PortalRun`,
  plus reading and splitting the messages and `ReadyForQuery`, with socket syscalls excluded on
  both sides; the result row's `printtup` is counted on Postgres's side and its encoding on ours.
- AC-21: `pscale-wire` holds the 95% line floor; `cargo mutants -p pscale-wire` leaves every
  surviving mutant listed in VERIFIED.md with why no test can see it, or killed.
- AC-22: Postgres's own tests of what this part ports pass: Postgres 17.12's `libpq_pipeline`
  program (`src/test/modules/libpq_pipeline`), built from the official source, runs every test
  it lists unchanged against `pscale-wire`, and each protocol trace Postgres ships for it is
  equal once the `F`/`L`/`R` fields (Postgres's C file, line and routine) are removed. The
  traces also replay in `cargo test` through `Connection`, and the statements of the tests
  without a trace (`uniqviol`, `pipelined_insert`, cursors, suspended portals) are oracle
  transcripts recorded from Postgres 17.
- AC-23: The SCRAM cases of Postgres 17.12's `src/test/authentication` (`001_password.pl`'s
  scram-sha-256 section, `require_auth` checks and bad password; every case of
  `002_saslprep.pl`) end through that build's libpq as the Perl tests expect; verifiers are
  built from the `pg_saslprep`'d password, as `scram_build_secret` builds them.

## Test plan

AC-1 to AC-10, AC-12: oracle transcripts, recorded from Postgres 17.12, and the same
conversations replayed against `pscale-wire`; a test engine answers the handful of statements
the conversations use as Postgres does, so a difference is the front end's. Each transcript is
first seen to fail against a stub that answers `ReadyForQuery` only. AC-4: the RFC 7677 vector,
written as text from the RFC; libpq in AC-15 is the independent client. AC-11, AC-13, AC-14, AC-18:
unit and property tests; AC-13's recorded bytes come from Postgres (`COPY ... BINARY` and text
results). AC-15: an ignored test run by `scripts/wire-oracle.sh` when psql and pgbench are on
PATH. AC-16: `scripts/model-check.sh` with one mutant per rule. AC-21: the gate, and
`cargo mutants` run by hand. AC-17: an ignored test with a counting allocator, run by
`scripts/wire-oracle.sh`. AC-19, AC-20: `scripts/wire-baseline.sh` runs Postgres 17 and the
benches under callgrind and prints both counts. AC-22, AC-23: `scripts/pg-tests.sh`, over a
test engine that knows `libpq_pipeline`'s statements and the authentication tests' roles; seen
failing before the fixes it found. pg_hba.conf, md5, plain password and `.pgpass` cases are not
ported: pscale offers SCRAM only and has no pg_hba.conf.

## Request budget

None: the front end makes no object-store request.

## Performance budget

Hot paths, in `crates/wire/benches/wire.rs`, each reporting time and allocations per operation;
the Postgres comparison is in instructions (AC-19, AC-20), since callgrind counts are stable on a
shared host and wall time is not, and like is compared with like:
- `rows/encode_text_2048` and `rows/encode_binary_2048`: one 2,048-row batch of (`int4`,
  `int8`, 16-byte `text`, `bool`, 10% NULL) to `DataRow` bytes, against `printtup` for
  `SELECT a, b, c, d FROM t` on the same rows (AC-19, AC-18).
- `session/extended_roundtrip`: `Bind` + `Describe` + `Execute` + `Sync` of a named one-row `int4` statement
  through `Connection` with a constant engine, against Postgres's protocol-layer share of a
  prepared `SELECT 1` (AC-20, AC-18).
- `frame/decode_pipeline`: decoding a pipeline of `Bind`/`Execute` frames, ≥ 1 GB/s.
Also reported, not a per-core claim: pgbench `-M prepared` TPS and server CPU per transaction
against the example server with a null engine, beside Postgres 17's. Profiles by callgrind (this
host has no `perf`). Wall-time numbers on the cloud host are provisional.

## Risks

The test engine imitates Postgres for a few statements; a transcript proves the front end, not
SQL. Recorded transcripts can go stale when Postgres 17 changes in a minor release:
`scripts/wire-oracle.sh` catches it. The 64 MiB message bound is lower than Postgres's 1 GB; a
client sending a larger single statement or bind value is refused, documented in OQ-51.

## Tasks

- M3.1: this spec, the umbrella, OQ-51 and `scripts/pg17.sh`.
- M3.2: `pscale-wire`: codec, `Connection`, SCRAM, the column encoder, the Tokio listener, the
  oracle transcripts, benches and the TLA+ model (AC-1 to AC-21), Postgres's own tests (AC-22,
  AC-23).
- M3.3: TLS and direct TLS on rustls with the aws-lc-rs provider; JWT in the password field.
- M3.4: `CopyIn` and `CopyOut`.
- M3.5: admission: a connection cap refusing with `53300` and an authentication timeout.
