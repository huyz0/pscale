# M3 part: databases with the same schema share it in memory

Part of [M3](../SPEC.md); owns AC-800..819.

## Serves

NFR-S8 (what one more database with a known schema takes), OQ-122 (the decision), NFR-E1 (nothing is left of closed databases), OQ-52 (the plan cache), OQ-120 (counts stay with a database).

## Delta

With 40 tables and 120 indexes, a database took 197 KB once it was open and 588 KB more for the plans of 40 prepared joins, whatever others the node had open.

- **Definitions** (`pscale-catalog`, `shared.rs`). A catalog that was committed is looked up in a set of the node, part by part: each table, the sequences, the views, the schemas, and
  the whole of them. What equals one that is there is that one from then on. A tenant with a column of its own has one table and the lists for itself. Comments are beside the whole.
- **Ids are part of what is compared,** other than OQ-122 first said. So a definition is used as it lies there, by the executor too, and no id has to be put in when a plan starts. Equal migrations give equal ids unless something
  took ids between them. The two common cases of that go away: a definition that is rolled back gives its ids back.
- **Plans** (`pscale-sql`, `cache/`). Databases whose whole schemas are one have one set of plans for them, beside each one's own. A database uses a shared plan as long as its counts agree with what the plan was made for (OQ-120); else it gets one of its own, for the constants that are off or for all. A plan made by a database's counts takes the place of a shared one made by guesses once it ran well.
- **What is a database's own in a schema** parts no plans (M3.283): where rows, entries of indexes and states of sequences lie after a `TRUNCATE`, a `REFRESH` or another command that writes them anew, and what rows read as that are older than a column. A plan has none of it; a scan looks it up by the table's and the index's id. An index keeps its id for good, and its new place is stored beside it, under a number of a range apart from ids.
- `pscale.share_plans` turns sharing of plans off for a session, `--set` for a server.

Not changed: what is stored, but for the places of indexes (catalog format 4). Catalogs that one transaction sees alone are not shared, nor are plans made under them.
Not covered: projects (NFR-X3) and databases with a customer's key, which the server does not know yet: a node's databases are one project's.
Sharing between databases whose ids differ is left to OQ-122's reopen condition.

## Acceptance criteria

- AC-800: Two databases of a node with the same tables, sequences, views and schemas have one copy of each, and a database that runs the same `ALTER TABLE` later comes to the same copy again. One with a column more shares every other table.
- AC-801: What is shared never differs from what the database's own rows say: over random definitions in several databases, in any order and with failures, each catalog equals one read without sharing.
- AC-802: Once the last database that has a definition is closed or changed, a sweep frees it; with all closed the set holds nothing. Without a sweep its lists stay within about twice what is in use.
- AC-803: Ids that a definition took which was rolled back are given out again once no definition of the database is under way, and never one that a commit may have used: 1,000 seeds of definitions, failures, commits whose client is gone, and closed databases.
- AC-804: A statement that runs in one database, by simple query or prepared, is not planned again in another with the same schema and about the same table sizes. One under another setting, `search_path`, or schema is.
- AC-805: A shared plan holds no text or value of the statement that it was made for but its words with the constants left out, and none is shared where a constant is part of the plan.
- AC-806: Answers are the same with sharing and without, over random schemas, data and statements in several databases at once.
- AC-807: A database whose counts are far off what a shared plan was made for gets a plan of its own, by its own counts, and other databases keep the shared one. With tables of 10 to 60,000 rows, whose sizes differ by up to four times between databases, and differing skew, once a database has run a statement, at most 1 in 100 of its runs by a shared plan does over 1.1 times the counted work it does without sharing, and all statements together do no more. A plan that pairs all rows of two inputs is not shared.
- AC-808: Shared plans take at most 16 MiB of a node; one database brings in at most a quarter of it; a statement has at most four shared plans, for tables of other sizes. A set goes with its last database.
- AC-809: Measured: of 100 databases of 40 tables and 120 indexes each after the first ten takes at most 16 KB once open and at most 4 KB more for 40 prepared joins. The same for those where a migration failed and ran again; one with a column of its own takes at most 16 KB for its catalog.
- AC-810: Measured: a simple lookup by key costs no more CPU than before with one database, and with 1,000 databases of one schema used in turns by 4 clients at least as many run a second as before.
- AC-811: Databases that differ in where rows, entries and sequences lie or in what older rows lack have one set of plans, and what is defined later has the same ids in each: after `TRUNCATE`, with `RESTART IDENTITY`, `ALTER COLUMN TYPE`, `ADD COLUMN ... DEFAULT now()` and `ALTER SEQUENCE ... RESTART`. One that differs in anything else has plans of its own.
- AC-812: Such a database runs the plans of others: nothing more is held after its reads by key, by index and by scan, its joins, locks and writes.
- AC-813: Whoever planned it, a statement reads and writes the rows and entries of its own database where they are when it runs, also one prepared before they were written anew; a snapshot from before gets 40001 and never an empty table.
- AC-814: So do scans of vector and text indexes, and parts of plans that other nodes run.
- AC-815: Measured: of 1,000 databases with such changes after the first ten takes at most 16 KB once open and at most 4 KB more for 40 prepared joins. A lookup by key takes at most 1% more instructions than before.

## Test plan

- AC-800, AC-802: unit tests of `shared.rs`, and `crates/catalog/tests/shared.rs` over stored catalogs. A definition that differs in one field only and is taken for equal is the fault to plant, for each field.
- AC-801: the same file, from seeds.
- AC-803: `crates/catalog/tests/reopened.rs` and `crates/gateway/tests/idle.rs`, whose check that no id is given twice exists.
- AC-804, AC-805, AC-808: unit tests of the cache.
- AC-806, AC-807: `crates/gateway/tests/shared.rs`, with a server that shares and one that does not.
- AC-811: `crates/catalog/tests/shared.rs`. AC-812, AC-813: `crates/gateway/tests/shared_moved.rs`, and the comparison of AC-806 with such changes among its own. AC-814: `crates/node/tests/moved.rs`, `cluster_fragments_random.rs`. The faults to plant: each field left in the plain form, and each look-up left out.
- AC-815: `same_schema.rs`, kind `anew`, and `session.rs`.
- AC-809: `crates/node/benches/same_schema.rs`. AC-810: `crates/gateway/benches/session.rs` and `same_schema.rs`.

## Request budget

None: a catalog is read from the store as before, and then compared.

## Performance budget

| Path | Benchmark | Target |
|---|---|---|
| opening a database, reading its catalog after a change | `benches/idle.rs`, first answer | at most 5% more than before |
| a statement whose plan is found | `crates/gateway/benches/session.rs` | no more than before |

## Risks

- *A field left out of the comparison* gives a database another's definition: equality is derived, never written by hand, and AC-801 looks for it.
- *One lock for all databases of a schema.* A shared plan is found under a lock that readers share; AC-810 measures it.
- *A look-up left out* would read the place where another database, or this one before, has its rows: the reference in a plan has a number that no rows can have, and using it is an error.
- *Ids that drift apart* (tables of a tenant's own) end the sharing of plans, and of the tables made after that. OQ-122 says when to look again.

## Tasks

- M3.280: definitions (AC-800 to AC-802).
- M3.281: ids given back (AC-803).
- M3.282: plans (AC-804 to AC-808), and the measurements (AC-809, AC-810).
- M3.283: plans shared by databases that only differ in where rows lie and what short ones read as (AC-811 to AC-815).
