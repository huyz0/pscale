# M3 part: idle databases are closed

Part of [M3](../SPEC.md); owns AC-740..749.

## Serves

NFR-E1 (an idle database holds no memory), OQ-122 (the decision, its last point), NFR-L3 (the first query after a pause), NFR-T1 (one database's opening holds no other up).

## Delta

A database that was opened stayed in memory until its group's leader changed: its catalog, plans and table sizes, 240 KB for 40 tables and as much again for plans.

- `pscale-gateway`: `opened::Opened` has the open databases of a term. `Gateway::close_idle`, which the node calls, closes those that nobody has used for `Settings::close_idle`. A database is
  taken out under the map's lock and only if nothing else holds it: no session, no commit that goes on without its client, no search index being opened. So there are never two of one in a term, however the time is told.
  The terms that this node led before are swept too.
- Each database is opened by itself. One lock was held for all openings of a group, over their reads; that was rare enough while each was opened once in a term.
- `pscale-catalog`: `Database::open_among` reads at a view, not the newest that is committed. A client that is gone may have left a commit on its way to the log, and nothing holds the database then. The ids it takes must be seen by who opens the database next; readers
  at a view wait for such commits.
- `pscale-node`: a task sweeps twelve times in that time, every 5 s by default. `--close-idle SECONDS`, 60 by default; 0 closes none.

- Before a database is closed, one commit writes how far its sequences really are, if memory has numbers that the log counts as given out (32 at a time). Without that each pause would skip up to 32, and a small sequence would run out
  after a few visits. If the commit fails they are skipped, as after a crash.

- The `pscale` binary has jemalloc's background threads on. Without them a process that has nothing to do never gives back what was freed: 399 to 478 MB of 906 stayed.

Not changed: row ids are counted by the term, not the database. Plans are lost, and what OQ-120 counts.
An idle *session* keeps its database open: NFR-E1 defines idle as without sessions.
Not covered: equal schemas shared in memory (the rest of OQ-122), rows of idle databases in the memtable, which go with its next fold, and the names of databases that a node remembers
(65,536 at most, NFR-E1's exemption). A value for each database waits for settings that a database can have.

## Acceptance criteria

- AC-740: A database is closed once nobody has used it for `close_idle`, no sooner, and by the second sweep after that time at the latest. A use between two sweeps counts; one while a sweep writes numbers back (5 s for a group at most) may count from that sweep's start. With 0 none is.
- AC-741: A database stays open while a session has it, or a commit or the opening of a search index goes on for a client that is gone.
- AC-742: While clients connect, define tables, take numbers from sequences and vanish at any moment, and databases are closed at any other, no table id, row id or number is given twice, nothing acknowledged is lost, and a sequence only goes up.
  1,000 seeds.
- AC-743: Two that open one database at once read its catalog once. An opening that fails or is given up leaves the next to try again, and one that takes long holds up no other database.
- AC-744: A database opened while a commit of a client that is gone is on its way gives out no id that this commit takes.
- AC-745: A running node closes a database by itself, and its next session finds everything there. A sweep makes no request to the object store, unless a sequence that was used has its row in files alone.
- AC-746: With 1,000 databases of 40 tables that ran 40 plans each, closing gives back at least 90% of the memory that opening them took, all that was allocated for them is freed, and the same holds when all are opened and closed again.
  (First written as "within 10% of what it was before": the allocator keeps its notes on the most memory it ever had, which that did not allow for.)
- AC-747: Measured and noted: the time to the first answer in a database that was closed against one that is open, and a sweep over 100,000 open databases: 1,024 are looked at in one hold of the lock, on average in less than 1 ms.
- AC-749: No number of a sequence is skipped by closing: one with `MAXVALUE 80` gives out 1 to 80 to clients that come and go while its database is closed again and again. If a commit fails its numbers are skipped and the database is closed all the same; while the group does not serve but may again, it stays open with its numbers.
- AC-748: Every planted fault in `opened.rs` and in the use of it fails a test, or has its reason.

## Test plan

- AC-744 first, in `crates/catalog/tests/reopened.rs`: a commit that is held at the disk, whose client is gone. It fails on main, where the id is given twice.
- AC-740, AC-741, AC-743: unit tests of `opened.rs`, with a time that the test tells.
- AC-742: `crates/gateway/tests/idle.rs`, sessions over a simulated node, from a seed. Closing without looking who holds a database is the fault to plant.
- AC-745: `crates/node/tests/node.rs`, over a real node.
- AC-746, AC-747: `crates/node/benches/idle.rs`, and `crates/gateway/benches/idle.rs` for the sweep.
- AC-749: `crates/gateway/tests/idle.rs` over threads, seen failing without the commit, and `crates/catalog/tests/reopened.rs`.

## Request budget

No request for closing; a database whose sequences were used makes one small commit, and a GET for a sequence whose row has gone to files and is not in the cache: a session that took a number before a fold and left long after. Opening a database again reads its catalog as after a restart: from memory or the cache, else a GET for each block that has some of it. A database that is used once in more than 60 s pays that each time;
its requests follow its use, not time.

## Performance budget

No statement's path changes. A connection takes one more atomic count. The commit before closing is no client's to wait for. The first statement after a pause of more than 60 s reads the catalog and plans anew: AC-747 has the cost.

## Risks

- *A holder that nobody thought of,* such as a task with an `Arc<Open>`, keeps a database open for good: AC-746 finds it for what exists. New ones hold a `Weak`.
- *A tenant with a statement a minute* that connects for each opens its database each time. OQ-122 says when to look again.
- *Many tenants that wake at once* open their databases side by side. `--max-connections` bounds how many.

## Tasks

M3.260 all of the above.
