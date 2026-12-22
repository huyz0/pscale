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

With `--store s3://BUCKET` or `gs://BUCKET` (decision OQ-58) memory and the log hold the newest rows
only: a thread of its own (`pscale-files`) writes the others to files in the object store, merges
those, and lets the log go up to them. Reads go through a cache in locked memory
(`--cache-memory`), with a tier on the local disk if `--cache-disk` gives it space. The memory lock
needs a `memlock` limit (`ulimit -l`) of one and a quarter times the cache, or an eighth more than
the cache and 16 MB if that is more; `--unlocked-cache` goes on without it. File work that fails is
tried again, and said on standard error, the same reason once in ten minutes.

The files' names hold a number derived from the master key (`HH/claim/N`, `HH/manifest/N`,
`HH/sst/N/ID`), so nodes may share a bucket. `store` in the directory names the object store the
rows are in: a node does not start with another, or without.

**Never run two nodes from one directory's data**, such as a copy of it or a backup beside the
original. Whichever writes files second is refused them: its reads of the files fail (`58030`), so
do its commits once memory is full (`53200`), and it does not start again. The rows it committed
since are in its log alone: keep that directory. That second node may be the original. A backup of
the directory is also no backup of the rows: commits made after it are missing without an error,
unless the original wrote files since.

```bash
AWS_REGION=eu-west-1 PSCALE_PASSWORD=secret pscale --data /var/lib/pscale --store s3://my-rows
```

A node runs until it is killed: a start replays the log, so there is nothing to shut down. If the
store stops (a failed write or sync) the process ends with status 1.

Not here yet: TLS, more than one node. Without `--store` all rows are in memory, up to
`--data-memory`, and the log is never cut.

Tests: `tests/psql.rs` compares psql's output with Postgres's, `tests/kill.rs` kills the binary
under load and counts what was acknowledged, `tests/node.rs` starts and restarts a node,
`tests/files.rs` one with an object store, in memory or at a real endpoint (`scripts/rustfs.sh`,
`scripts/gcs.sh`).
