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

`pscale --help` lists the options. The directory holds `log/`, the replicated log's segments and `master.key`, from which each database's key is derived; without the key the log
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

## Several nodes

Three nodes with a voter each of one group make a server that outlives any one of them (decision
OQ-69). All of them get the same two files, and each a certificate of one authority:

```bash
cat > cluster <<EOF
node 1 10.0.0.1:7000 az-a
node 2 10.0.1.1:7000 az-b
node 3 10.0.2.1:7000 az-c
group 1 1 2 3
EOF
(umask 077; head -c 32 /dev/urandom > cluster.key)
# On node 2; its certificate is for the name node-2.pscale.internal.
pscale --data /var/lib/pscale --listen 0.0.0.0:5432 --cluster cluster --node 2 \
  --cluster-key cluster.key --peer-cert node-2.pem --peer-key node-2.key --peer-ca ca.pem
```

The nodes elect a leader among themselves. A commit is acknowledged once two of the three have it on
disk. When the leader is lost the next one serves within seconds, with all that was acknowledged.
Clients also need the same user and password on every node.

- **A client connects to any node.** A database is in one group, and that group's leader runs all its
  sessions: a node says on standard error when it begins to. The others pass on what their clients and it say. When it is lost, a session between two
  transactions goes on at the next one with its settings and prepared statements; one in a transaction gets
  `40001`, and a statement that was running `08007`, for it may have been done. While no node serves the
  databases a client waits, 30 seconds at most, then it gets `57P03`
  ([details](../relay/README.md)).
- **Databases are spread over the groups.** With more `group` lines, each on the nodes it names, the server puts a
  new database in one of them, or `CREATE DATABASE d WITH anchor = 2` says in which; it stays there. Group 1 also
  keeps the list of databases: without a leader of it none is created, and a node lets clients in only to databases
  that it has been asked for before.
- **A spread database** (`CREATE DATABASE d WITH spread = true`) is one whose tables may lie in several groups;
  whether it is cannot be changed. `CREATE TABLE t (...) WITH (pscale.group = 2)` puts a table with its indexes in
  a group for good; one that names none lies with the catalog, in the database's anchor. `WITH (pscale.replicate =
  'all_groups')` keeps a copy in every group instead, for a small table that others refer to or are joined with: a
  read takes the copy at hand, and a write goes to all, so it waits while any group has no leader (decision OQ-103). A transaction may use
  tables of several groups, at every level. At SERIALIZABLE one that wrote gets `40001` if anything it read has changed by
  its `COMMIT`, where Postgres refuses only some of these (decision OQ-79). Its transactions are ordered by the nodes' clocks, so it takes writes only where
  `--clock-error` says how wrong the machine's clock may be, in microseconds, and a commit takes twice that
  longer. The cluster file's line `max_offset US` bounds how far clocks may be apart (10,000 without it); a node whose
  error may be over 80% of it does not start. **What `--clock-error` says must be true,** or a transaction may miss
  one that ended just before it began; none is ever half done.
- `cluster.key` takes the place of `master.key`: what is stored is sealed under it, so losing it loses the
  data. A node whose key or cluster file differs is refused by the others, and both sides say so on standard error, the same reason once in ten minutes.
- **A group's voters cannot be changed yet, not even with all nodes stopped.** `node` in the data directory says
  which node's it is and who votes in its groups; a node does not start with another's data or among other voters.
  Nodes with new directories cannot tell, so do not try: two that are new in a group of three elect a leader
  without the data. For the same reason a server of one node does not become one of several.
- **A node that lost its data directory must not start again under its number.** It has forgotten what it
  voted for and what it acknowledged, and with it as one of two a commit could be lost. The two others go on
  without it.
- `--data-memory` is what a node's groups share. All nodes need the same `--store`, or all none: one with
  another is refused like one with another key.
- With an object store, a group that lost its quorum for good goes on if it has six nodes and three
  are left (OQ-50), within about 12 s. It then has those three as its voters: the others are not taken back in, and it does
  not get over a second such loss. Any other waits until enough are back.
- While a node is down the others keep the log that it misses, in memory and on disk, without a bound (AC-43).

Not here yet: TLS for clients, moving a leader without an error, changing the cluster file while it runs. Without `--store` all rows are in memory, up to
`--data-memory`, and the log is never cut.

Tests: `tests/psql.rs` compares psql's output with Postgres's, `tests/kill.rs` kills the binary
under load and counts what was acknowledged, `tests/node.rs` starts and restarts a node,
`tests/cluster.rs` three nodes over TCP, `tests/cluster_kill.rs` three processes of which the leader is killed
again and again under load, `tests/cluster_groups.rs` databases in several groups, `tests/cluster_spread.rs` the recorded answers of
Postgres with tables in three groups, `tests/cluster_ddl.rs` and `tests/cluster_tables.rs` definitions and lock waits there, `tests/files.rs` one with an object store, in memory or at a real endpoint (`scripts/rustfs.sh`,
`scripts/gcs.sh`).
