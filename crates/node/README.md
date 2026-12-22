# pscale-node

One node, wired (decision OQ-57), and the `pscale` binary: a store in a directory, the SQL service
over it, the listener, and a thread that ticks the store's clock and the statements' deadlines
every 10 ms.

```bash
PSCALE_PASSWORD=secret cargo run --release -p pscale-node -- --data /var/lib/pscale
psql -h 127.0.0.1 -U postgres
```

The binary to ship or to compare with Postgres is `cargo build --profile dist -p pscale-node`:
optimised across crates, some 10% less CPU for a commit and minutes more to build.

`pscale --help` lists the options. The directory holds `log/`, the replicated log's segments with
one voter, and `master.key`, from which each database's key is derived; without the key the log
cannot be read. A log written before payload format 3 (December 2026) is not read either: start
with a new directory. A node refuses to start beside a log whose key is missing or readable by
others. The log is written with direct I/O and one `fdatasync` per group of commits; `--buffered`
is for file systems without direct I/O and syncs just as well.

A node runs until it is killed: a start replays the log, so there is nothing to shut down. If the
store stops (a failed write or sync) the process ends with status 1.

Not here yet: TLS, more than one node, the object store (all rows are in memory, up to
`--data-memory`), purging the log.

Tests: `tests/psql.rs` compares psql's output with Postgres's, `tests/kill.rs` kills the binary
under load and counts what was acknowledged, `tests/node.rs` starts and restarts a node.
