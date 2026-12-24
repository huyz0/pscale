# pscale-wire

The Postgres wire protocol (v3.0, with 3.2 negotiated down) in front of pscale's SQL engine:
startup, `SSLRequest`/`GSSENCRequest` refusal, SCRAM-SHA-256, simple and extended query with
pipelining and skip-to-`Sync` recovery, row limits and `PortalSuspended`, `CancelRequest`, and
`DataRow` encoding straight from column batches. Behaviour is Postgres 17's, checked by
recorded transcripts. Spec: [M3 wire](../../docs/milestones/M3/wire/SPEC.md). Decision: OQ-51.

The message codec started as a port of pgprox's `pgprox-proto` (frame splitting, startup
decoding, the backend message builders) and was reshaped for a server: Postgres's limits and
error texts, length patching in one output buffer, and batch encoders.

## What is here

| Module | Holds |
|---|---|
| `read` | `Reader`: bounds-checked big-endian fields and C strings over a message body |
| `startup` | the startup packet: protocol version, parameters, `_pq_.` options, SSL/GSS/cancel requests |
| `frontend` | frame headers with Postgres's small-message limit, and frontend message decoding |
| `scram` | SCRAM-SHA-256 server side (RFC 5802, 7677): verifiers, the mock exchange for unknown roles |
| `out` | `Out`: backend messages written into one buffer, lengths patched in place |
| `error` | `PgError`: severity, SQLSTATE and the fields Postgres sends |
| `engine` | the `Service` and `Session` traits the SQL engine implements |
| `output` | `Output`: what a session writes results through (fields, batches, completion) |
| `rows` | `Batch`, `Column`, `Values`: Arrow-shaped columns, and their text and binary `DataRow` encoders |
| `conn` | `Connection`: the sans-I/O protocol state machine, from startup to `Terminate` |
| `extended` | the ready phase: simple query, `Parse`/`Bind`/`Describe`/`Execute`/`Close`/`Sync`/`Flush` |
| `net` | `Server`: the Tokio listener, one task per connection, the cancel-key table |
| `stream` | `Stream`: a client's connection, read and written in the way of where it is served; it can be taken in two and joined again |
| `seat` | Where a connection is served: a shared thread, or one of its own while its client is busy (OQ-74) |
| `testkit` | (feature `testkit`) `ScriptService`, an engine answering the oracle's statements as Postgres does |

## Running it

```bash
cargo test -p pscale-wire --features testkit      # unit, property and oracle replay
scripts/wire-oracle.sh                            # plus psql, pgbench and 1,000 idle connections
scripts/wire-oracle.sh --record                   # re-record transcripts from Postgres 17
cargo run --release -p pscale-wire --features testkit --example wire_server -- 127.0.0.1:54321
```
