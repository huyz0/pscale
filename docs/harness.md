# The agent harness

pscale is built by agents end to end, so the harness is how its rules hold when nobody is
watching. It is distilled from the two sibling projects that already run this way: huyz0/pstore
(about 290 milestones) and huyz0/opensearch-serverless (about 2,100 PRs). This page is the record
of what was taken, what was changed, what waits, and what was refused, with the reason for each,
and the table of every check with what it cannot see.

## The checks

Run all of them with `scripts/gate.sh`; the no-build ones alone with `scripts/tree-checks.sh`.
Each check is proven able to fail by a planted violation in `scripts/selftest-checks.py`.

| Check | Enforces | Cannot see |
|---|---|---|
| `selftest-checks.py` | every check below refuses each of its planted violations on a clean tree it accepts | a rule no case plants |
| `check-harness.py` | `.claude/skills` links to `.agents/skills`; skill frontmatter, `## Enforced by`, 100 lines; AGENTS.md names every skill and stays under 5,500 bytes; named skills and scripts exist; CLAUDE.md files are `@AGENTS.md`; every check is documented here and run by something | a description that triggers at the wrong moment; a rule stated twice in different words |
| `check-links.py` | every relative Markdown link resolves | anchors, external URLs |
| `check-design.py` | requirement rows: unique ids, priority v1, v1.x, v2 or No, and a check on every v1 and v1.x row; every decision has a summary row, a section and a `Reopen if:`; every FR-, NFR- and OQ- id cited outside docs/research/ resolves | whether a check tests its requirement; whether a reopen condition will ever be measured |
| `check-specs.py` | `docs/milestones/M<n>/` names and `M<n>/<part>/` kebab-case parts (an umbrella `## Parts` links each; AC ids unique across parts), SPEC.md sections and size per spec, `## Serves` cites ids, unique criteria; VERIFIED.md has one line per criterion naming an existing test, a command or a NOT-RUN or OBSERVED-NOT reason | whether the evidence is true |
| `check-rust.py` | once Rust exists: no second crypto module and no TiKV Raft crate in any manifest or `Cargo.lock` (OQ-10, OQ-42; exceptions no shipping build compiles in `scripts/crypto-allow.txt`); a workspace with pinned toolchain, the x86-64-v3 build baseline and the required lints (`unsafe_code = "deny"`, the unsafe-block clippy lints, `missing_docs`, no print or `dbg!`); `pscale-*` crates with README, AGENTS.md, CLAUDE.md, inherited lints, and `benches/` or a stated `cold` reason; `unsafe_code` lifted only per item (never inner, never on a `mod` or inherent `impl`, also through `expect` or `cfg_attr`), no silencing of the unsafe clippy lints or their groups for a module or impl; comments and strings are ignored; every file that lifts `unsafe_code` or derives a POD trait listed in `scripts/unsafe-files.txt` with a reason, no stale or non-Rust line; test-only features (`pscale-crypto`'s `sim`, `pscale-raft`'s `mutants`) only from dev-dependencies, never a normal dependency or a forwarding feature; object-store clients only in `pscale-blob`; `// LIST:` on every LIST there; 500/1,000-line modules with a shrink-only baseline; no milestone ids in comments; no file names a real clock (`Instant`, `SystemTime`, chrono or time's `now`), OS entropy (including seeding from it and random UUIDs), `HashMap`/`HashSet`/`RandomState` or an OS-scheduled task outside the files in `scripts/nondeterminism-files.txt`, each with a reason (names, so imports, aliases and `collect()` targets are caught) | wrong or unprofitable `unsafe`, a benchmark that misses the hot path, a module mixing concerns, a request scaling with the wrong thing, nondeterminism by another route (an API not on the list, such as a runtime handle's `spawn`; a dependency's own clock or hasher, a glob import used without the name, an iteration over pointer addresses) |
| `check-commit-msg.sh` | `type(scope): lowercase` subject of at most 72 characters; `Spec:` on feat, fix and perf; no AI attribution. The commit-msg hook runs it; CI runs the attribution rule on every commit of a PR, and every rule on the PR title and body, which become the squash commit | whether the Spec is the right one |
| `scripts/gate.sh` | the above, then, once a `Cargo.toml` exists: `cargo fmt --check` on the workspace, then on the crates `affected.py` selects (every crate with `--all`): clippy `-D warnings`, rustdoc lints, tests under `cargo llvm-cov --fail-under-lines 95` with all features (the FIPS module), then the tests again with default features. Tests run under cargo-nextest when installed (`.config/nextest.toml`: a test is reported after 15 s and stopped after 5 min). Every step keeps its exit status and prints its time. `--part coverage` is all but the tests with default features and `--part default` those alone, for two machines | whether a covered line is tested (mutation testing, below); on a PR, the 95% floor is over the crates tested, the whole workspace's only on main and nightly |
| `affected.py` | what a change can break, derived from git and `cargo metadata`: each changed crate and every crate depending on it (normal, build or dev, transitively); for a `Cargo.lock` change, the crates whose resolved graph holds a package that changed or got other dependencies; every crate for the workspace manifest, toolchain, `.cargo/`, the gate or CI; nothing for docs, skills, scripts and the models; every crate for any path no rule names. Used by `gate.sh` and CI's `changes` job, which also runs the TLA+ models only when `model/` changed | a test reading a file outside its crate under a path it calls non-Rust; a dependency outside Cargo. The full gate on main and nightly is the backstop |
| `selftest-affected.py` | `affected.py` selects the right crates and models for each kind of change, on a five-crate workspace with normal, dev and transitive dependents, in git and lockfile modes; and on cargo's own metadata for a dependency only a feature pulls in; seen failing on a dropped transitive step, dropped dev-dependencies, dropped untracked files and a resolve without `--all-features` | a rule no case covers |
| `gate-passed.py` | nothing: it saves runs. `.githooks/pre-push` asks it whether the gate passed before on the same committed files, with the same compiler and at least the crates it would test now; then only the tree checks run. A change stacked on another has the same files again once that one is squashed into `main`, and needed a second run of up to an hour. CI asks it of the earlier runs of the same pull request, which so may be opened and tested before the ones it is stacked on are merged; `main` runs everything whatever was tested before | what the gate reads outside the tree, and tests that fail now and then: they had one run, CI is the second; coverage below 95% of a crate that had it made up for by one no longer tested |
| `selftest-gate-passed.py` | the real hook, in a small repository, runs the gate for other files, crates or compilers, for files not committed or changed during the run and after a failure, and not for the same ones, and half a run stands for that half alone; seen failing with each of these rules taken out | a rule no case covers |
| `model-check.sh` | the TLA+ specs in `model/` pass TLC as configured, and each rule the design relies on, turned off, makes TLC find a violation (a mutant run per rule). CI job `model`, not the pre-push gate: four shards side by side | violations beyond the bounds in model/README.md; message-level races inside the atomic steps; drift between a spec and the code, until trace validation |
| `rustfs.sh` | `pscale-blob`'s conformance cases, a ranged GET and the request meter against a RustFS server it starts on loopback (or the endpoint `PSCALE_S3_ENDPOINT` names), the storage path's own test and the `pscale` binary killed over it. By hand at a milestone, not the gate: it needs a RustFS binary | S3 behaviour RustFS does not share (throttling, 409 on a racing delete); real S3 latency |
| `gcs.sh` | `pscale-blob`'s conformance cases and the client over GCS, against `scripts/gcs-emulator.py` (an XML API server written from Google's documentation) on loopback, or real GCS when `PSCALE_GCS_BUCKET` names a bucket; then the storage path's own test and the `pscale` binary killed over it. By hand, not the gate | GCS behaviour the documentation does not state; real GCS latency and throttling |
| `pg17.sh` | puts Postgres 17.12 server binaries (zonky.io build from Maven Central, pinned by SHA-256) in the cache and prints their directory, for the differential tests and the per-core baselines. Linux x86-64 only | other platforms; Postgres built with options the zonky build lacks |
| `pg-tests.sh` | Postgres's own tests of what the wire ports: Postgres 17.12's `libpq_pipeline` (built from the official source, SHA-256 checked) runs all its tests unchanged against `pscale-wire`, with the traces Postgres ships compared, then the SCRAM cases of `src/test/authentication` through the same libpq (`scripts/lib/pg_auth_tests.py`). By hand at a milestone, not the gate: it builds Postgres | Postgres tests that need a SQL engine (regress, isolation): the executor's milestones port those; pg_hba.conf and non-SCRAM authentication |
| `pg-oracle.py` | records Postgres's answers for `pscale-sql`'s oracle tests: `catalog` writes `crates/sql/src/pgcat/*.tsv` from `pg_catalog`, `record` runs each corpus in `crates/sql/tests/oracle/` and writes its fixture with the corpus hash (the tests fail on a stale fixture or one not from Postgres 17), `operators` and `depth` generate those corpora, `regress` ports Postgres's own regression tests (`src/test/regress/sql`) into `regress/` corpora. By hand, against `pg17-build.sh start` | a behaviour no corpus statement exercises |
| `subqueries-vs-pg.py` | runs random queries with subqueries, `LATERAL`, `WITH` and recursions on pscale and on Postgres 17 at once and prints those answered otherwise. By hand, a minute a seed. It was seen to find the two errors of kept state that a review found first | speed; clauses it does not make: windows, `GROUPING SETS` |
| `pg-syscat.py` | records what every database of Postgres 17.12 has in its system catalogs into `crates/syscat/pg/`, from an empty database it makes and drops. By hand, against `pg17-build.sh start` | what depends on the machine or the cluster, which it leaves out |
| `pg17-build.sh` | builds Postgres 17 from the official source tarball after checking its published SHA-256, installs it in `/opt/pg17`, and with `start` runs a throwaway cluster on a socket in `/tmp/pg17`. By hand | nothing: it is a tool, not a check |
| `server-oracle.sh` | the server against what Postgres 17.12 answered: sessions over the wire, Postgres's regression files and isolation specs, psql over the binary. With `--record` it starts Postgres (`pg17.sh`), records all of it again and fails on any change first. The replay is also in the gate, recording is by hand | what no recorded statement exercises; row order and timing Postgres does not promise |
| `regex-oracle.py` | records what Postgres 17 matches for `pscale-regex`: `ported` runs the calls of Postgres's own `test_regex` module, `random` patterns made from a seed, `syntax` ones put together from pieces; the crate's tests compare without Postgres. `PSCALE_REGEX_CASES` names a longer recording. By hand | a pattern neither makes |
| `regex-vs-pg.sh` | nothing: not a gate. The patterns of `crates/regex/benches/regex.rs` over the same lines on Postgres 17, per line. By hand | wall time on a shared machine is provisional |
| `text-oracle.py` | records what Postgres 17's text search makes of texts for `pscale-text`: `tokens` of the parser, `stems` of 28 languages, `lexemes` of 29 configurations; the crate's tests compare without Postgres. `PSCALE_TEXT_CASES` names a directory of longer recordings. By hand | a text none of them makes |
| `text-values.py` | records what Postgres 17 makes of random `tsvector` and `tsquery` values, whole, broken and at the limits, for `pscale-text`; the crate's tests compare without Postgres. By hand | an expression or a value none of them has |
| `snowball.py` | writes `crates/text/src/stem/lang` from the Rust that Snowball's compiler makes. By hand | that the files are what it writes: that needs the compiler |
| `text-vs-pg.sh` | instructions of `to_tsvector`, `@@`, `ts_rank` and `ts_rank_cd` against Postgres 17's, exit 1 above half for the first or above Postgres's for the others. Not a gate, needs valgrind. By hand | a cache or branch miss is not counted |
| `copy-vs-pg.sh` | nothing: not a gate. `COPY` of three tables in and out, in text, CSV and binary, through the whole server and Postgres 17.12: CPU time per row, exit 1 where pscale takes more (M3 AC-445) | wall time; a table larger than memory |
| `cursors-vs-pg.sh` | nothing: not a gate. `DECLARE`, `FETCH` a row or a thousand at a time, back and held, `PREPARE` and `EXECUTE` through the whole server and Postgres 17.12: CPU time per transaction, exit 1 where pscale takes more (M3 AC-445) | wall time; many clients |
| `dump-vs-pg.sh` | nothing: not a gate. `pg_dump` 17 of one schema with its rows, from this server and from Postgres 17, plain, in each archive format and with the options that change its queries: exit 1 if a text differs (M3 AC-441). By hand. It was seen to fail on pgvector's objects without their extension and on rights of system tables shown without `pg_init_privs` | restoring; a dump by several connections |
| `server-vs-pg.sh` | nothing: not a gate. The whole server and Postgres 17.12 on one machine under the same client: throughput and CPU time per transaction with 1 and 8 clients, exit 1 where pscale takes more (M3 AC-107); `mixed`: a long query with and without helpers beside short statements (M3 AC-238) | a noisy host; CPU time spent in kernel threads |
| `replicated-vs-pg.sh` | nothing: not a gate. Three nodes with whole replicas, and Postgres 17.12 with two synchronous standbys: throughput and CPU time of all processes; with `PSCALE_TENANTS`, many small databases in twelve groups, clients at the right node and at any (M4 AC-80, AC-82) | a noisy host whose cores all servers share; latency between machines |
| `transfer-vs-pg.sh` | nothing: not a gate. A transfer between tables of two groups on two nodes, and between two Postgres 17.12 servers with `PREPARE TRANSACTION`: throughput and CPU time of all processes, exit 1 where pscale with one voter a group takes more (M4 AC-56) | a noisy host; CPU time spent in kernel threads; what a coordinator of the Postgres servers would write |
| `contend-vs-pg.sh` | nothing: not a gate. Clients at SERIALIZABLE that are in each other's way, over two groups on two nodes, and on one Postgres 17.12 server: commits a second, refusals and latency (M4 AC-67) | a noisy host; Postgres on several servers |
| `relay-vs-pgbouncer.sh` | nothing: not a gate. A client whose node passes it on, against one of Postgres 17.12 behind PgBouncer with and without TLS: throughput and CPU time of all processes, exit 1 where relaying takes more than PgBouncer without it (M4 AC-41) | a noisy host; CPU time spent in kernel threads; many idle clients, for which PgBouncer shares server connections |
| `server-oracle.sh` | the server against what Postgres 17.12 answered: sessions over the wire, Postgres's regression files and isolation specs, psql over the binary. With `--record` it starts Postgres (`pg17.sh`), records all of it again and fails on any change first. The replay is also in the gate; recording is by hand, and so is the second replay, with the rows in files | what no recorded statement exercises; row order and timing Postgres does not promise |
| `storage-vs-pg.sh` | the storage path's speed against Postgres 17.12 on one machine: a warm point read against an index probe, an absent key, a scan against a sequential scan, a flush against `COPY`. By hand at a milestone | wall time on a shared machine is provisional; nothing cold, nothing concurrent |
| `lookups-vs-pg.sh` | nothing: not a gate. Index scans and joins by key through the server, before and after a change and on Postgres 17: CPU and wall time of a query. By hand (M2 speed AC-269, M3 sizes AC-286, M3 tools AC-438, M3 feedback AC-728) | a noisy host; one session, everything warm |
| `queue-vs-pg.sh` | nothing: not a gate. A table used as a queue, through the server and through Postgres 17: how long it takes to find and to take the first row, with up to 500,000 deleted ones before it. By hand, some minutes (M11 merging AC-604) | a noisy host; one session |
| `real-tools.sh` | nothing: not a gate. asyncpg, psycopg, SQLAlchemy with Alembic, Django, Rails, GORM, Knex, Sequelize, TypeORM, Drizzle and Prisma, each at a pinned version, make a schema, change it, read it back and use its rows, here and on Postgres 17: exit 1 if a step gives something else and is not in `real-tools/differs.tsv` with its error and the feature it lacks, or is there and gives anything but that error (M3 tools AC-440). By hand, 15 seconds once the tools are installed. It was seen to fail on operator classes, before they were there | what else those tools do; Hibernate, EF Core, sqlx, JDBC |
| `tools-vs-pg.sh` | nothing: not a gate. The 380 recorded queries of twelve tools through the server and through Postgres 17: the median time of each as psql sees it, and which are slower. By hand, ten seconds (M3 tools AC-445) | a noisy host; one small schema, everything warm |
| `truncate-vs-pg.sh` | nothing: not a gate. `TRUNCATE` of a table with three indexes after 0 to 100,000 rows, and the first read after it, through the server and through Postgres 17, as psql sees them. By hand, ten seconds (M3 tools AC-447) | a noisy host; one session |
| `filled-vs-pg.sh` | nothing: not a gate. `CREATE MATERIALIZED VIEW`, `REFRESH` with and without indexes and `CREATE TABLE AS`, 10 to 300,000 rows, through the server and through Postgres 17, as psql sees them. By hand, a minute (M3 matviews AC-557) | a noisy host; one session |
| `drop-vs-pg.sh` | nothing: not a gate. `DROP TABLE` of a table with two indexes and 0 to 200,000 rows, through psql, against Postgres 17.12 (M2 dropped, AC-516). By hand, half a minute | a noisy host; one session |
| `shapes-vs-pg.sh` | nothing: not a gate. Reads of rows of six shapes from warm files against Postgres 17.12 on one machine: a key, an absent key, a range of 100 rows, a scan. By hand | wall time on a shared machine is provisional; nothing cold, nothing concurrent |
| `txn-oracle.sh` | interleaved transactions against Postgres 17.12 (`pg17.sh`): re-records `crates/store/tests/oracle/` (the Hermitage matrix at each level, and histories of four sessions from fixed seeds) and fails on any difference, then runs the replay test, in memory and over files. By hand at a milestone | histories that timing decides (deadlocks, an INSERT waiting beside another session) or that show two rows with one key are left out; SERIALIZABLE is in the matrix alone |
| `compaction-oracle.sh` | compaction against Postgres 17.12 (`pg17.sh`): re-records `crates/fold/tests/oracle/` from seeded transactions (INSERT, UPDATE, DELETE, TRUNCATE, DROP TABLE, rollbacks) and fails on any difference, then runs the replay test; `--baseline` times `VACUUM FULL` of `compact/gc`'s rows with and without the key index. By hand at a milestone, not the gate: it starts Postgres (fetched from Maven Central when absent) | Postgres behaviour outside the workload: isolation, concurrency, other statements; the transcripts hold Postgres's net row changes per commit, so pscale's own statement semantics are not under test, only its MVCC and GC over those writes |

Hooks: `.githooks/pre-commit` runs fmt and the tree checks, `.githooks/commit-msg` the message
rules, `.githooks/pre-push` the gate on what the branch changed, once for the same files. `scripts/setup-hooks.sh` installs
them. CI (`.github/workflows/ci.yml`) runs the same gate: on a PR over the crates it can break
(base: `origin/main`), on `main` and nightly over every crate, its two rounds of tests on two
machines (`--part`); the job `gate` is green when both are. The TLA+ models run when
`model/` or `model-check.sh` changed, and nightly. Dependencies are cached per `Cargo.lock`
(written by `main` only), and cargo-llvm-cov and cargo-nextest install as prebuilt binaries.

| Event | Gate | Models |
|---|---|---|
| PR, docs, skills or scripts only | tree checks, fmt | no |
| PR touching crates | crates changed and their dependents | if `model/` changed |
| PR touching the workspace manifest, toolchain, `.cargo/`, the gate or CI | every crate | if `model/` changed |
| push to `main` | every crate | if `model/` changed |
| nightly, or by hand | every crate | yes |

## Taken, and from where

| Practice | From | pscale form |
|---|---|---|
| AGENTS.md as a small layer-0 index; skills as procedures; docs as the one home of each rule; progressive disclosure | both | AGENTS.md, `.agents/skills/`, [principles.md](principles.md) |
| `.claude/` holds only adapters; `CLAUDE.md` is `@AGENTS.md`; `.claude/skills` is a symlink so Claude Code lists the skills | oss (pstore's adapters were commands only, and its skills did not list) | checked by `check-harness.py` |
| Skill frontmatter `WHAT: ... USE WHEN: ...`, `## Enforced by`, 100-line cap, AGENTS.md byte budget | oss | checked |
| The gate-design ladder: unrepresentable, derived, deterministic, committed, generated, agent, prompt | pstore | `gate-design` skill |
| A check is trusted only once seen failing; planted violations in one self-test | oss (pstore had one self-test script per check) | `selftest-checks.py`, one file |
| One list of no-build checks run by hook, gate and CI | oss | `tree-checks.sh` |
| One gate script; never pipe a step into `tail` | both | `gate.sh` |
| Spec before code with checkable criteria; VERIFIED.md with resolvable evidence and NOT-RUN | pstore's milestone layout, oss's checker | `docs/milestones/M<n>/`, matching the proposal roadmap |
| Plain-integer milestone ids | pstore (lettered ids crept in from M0a to M9j) | `check-specs.py` |
| Test first and seen red; property over examples; coverage is a floor, mutation is the answer | pstore `tdd` | `tdd` skill, plus pscale's tiers: differential against Postgres, simulation, model check |
| Review given the diff and denied the author's reasoning; two rounds nominal; split rather than a third blocking round; minors never block | pstore (one task reached eleven rounds), oss's subagent | `review` skill, `reviewer` subagent, `/review` |
| Two independent reviews for high-risk changes, a third breaks a tie | oss | `review` skill |
| No AI attribution in commits; Claude Code's attribution off in settings | both (the owner's rule) | `.claude/settings.json`, `check-commit-msg.sh` |
| Conventional subject and `Spec:` trailer, checked on the PR title because of squash merges | oss | `check-commit-msg.sh --title` in CI |
| `unsafe` denied at the root, allowed item by item in named patterns, with Miri and a safe twin | oss `unsafe-code` (pstore confines it to one crate) | `unsafe-code` skill, `check-rust.py`, and the per-file audit list `scripts/unsafe-files.txt` (OQ-40) |
| Measure first, one change at a time, numbers in the PR; Rust-first hot-path rules; `x86-64-v3` target | oss `rust-performance`, `.cargo/config.toml` | `performance` skill, with the Postgres baseline and allocation counts added |
| Object-store clients in one metered crate; `// LIST:` reasons | oss | `check-rust.py` |
| lucene-rust used by one crate, `pscale-search` | OQ-64 | `check-rust.py` |
| Module size with a shrink-only baseline | oss | `check-rust.py`, `scripts/size-baseline.txt` |
| No milestone ids in code comments | oss | `check-rust.py` |
| Deterministic code under a seed: no real clock, OS entropy or default hasher outside a listed runtime edge | FoundationDB and TigerBeetle simulation practice (OQ-39) | `check-rust.py`, `scripts/nondeterminism-files.txt` |
| One crypto module (aws-lc-rs through `pscale-crypto`) so a FIPS 140-3 build is a flag; no TiKV Raft | owner decision, 2026-12-20 (OQ-10, OQ-42) | `check-rust.py`, `scripts/crypto-allow.txt` |
| A feature with a measured downside is a setting; default on only when measured to win | both | [principles](principles.md#settings-and-switches) |
| Never claim a run you did not do; emulator and WSL2 numbers are provisional | both | AGENTS.md |
| Decide open questions yourself and record them with evidence and a reopen condition | the owner's rule for this project | `research` skill, `check-design.py` |
| `brevity` for replies | oss | copied |
| Probe for a Python that runs (Windows Store stub) | both | `scripts/lib/py.sh` |
| `.gitattributes` forcing LF on scripts and hooks, so a default Windows checkout (`core.autocrlf=true`) does not break `set -euo pipefail` | both | `.gitattributes` |

## New for pscale

- `check-design.py`: the requirement list and decision log are pscale's design contract, so their
  shape is checked. Its first run found four decisions without a reopen condition (OQ-8, OQ-9,
  OQ-12, and OQ-10 written as "Reopen when"); the three missing ones were added.
- The review rubric adds commit safety and Postgres semantics to the siblings' cost and bounds.
- Performance as a gated requirement (Huy's rule, 2026-12-20; OQ-40, NFR-L7): every core path at
  least matches Postgres 17 per core, 2× the goal. Every crate has `benches/` or says why not,
  every spec has a `## Performance budget`, and the review rubric rejects an unmeasured claim.
  The performance and unsafe-code skills arrive with the rule instead of with the first crate,
  because the first crate must already be written to them.

## Deferred: each arrives with the thing it operates on

A skill or gate that cannot run is worse than none, because it reads as capability.

| Item | From | Arrives with |
|---|---|---|
| Mutation testing in the gate (`cargo mutants` on the diff, sharded nightly) | both | the first crate with logic |
| `cargo deny`: licences, advisories, object-store crates banned outside `pscale-blob` | pstore | the first `Cargo.lock` |
| `s3-cost` skill and request-budget table checked against tests | oss, pstore | `pscale-blob` and the S3 fake |
| `architecture` skill, crate map generated from `cargo metadata`, layering check | oss | the second crate |
| Poisoned-lock check | pstore | the first lock |
| Build ceilings in `.cargo/config.toml` (jobs, debug info) | pstore (a mutation sweep killed a WSL2 VM twice) | the first workspace |

## Refused

| Item | From | Why |
|---|---|---|
| hsearch-style task ledger, packets and resource leases | via oss's review | project threads and PRs already give one branch per task |
| Docker-capped builds | lucene-rust via oss | the cloud sandboxes have no Docker |
| `scripts/review.sh` packets with a refused fifth round | pstore | the round budget is kept by the skill; the packet tooling is more than a two-round budget needs |
| Running the gate on macOS and Windows runners | pstore | Linux CI; Windows is the owner's desktop, where the scripts already probe Python |
| A generated AGENTS.md index and an SLO ledger | pstore | there are no services or objectives to state yet; the requirement list carries the targets |
| Refusing the "Requested by" line in a PR body | oss | the platform that opens PRs adds it and this project keeps it; generated-with footers and agent trailers are still refused |

## Where the sources disagreed

- **Unsafe:** pstore allows it in one crate, oss in any crate by pattern. pscale first forbade it
  with a per-crate exception; Huy's performance rule (OQ-40) moved it to oss's item-level patterns,
  Polars-style, keeping pstore's one-diff audit as a per-file list with the measured gain.
- **Spec layout:** pstore specs milestones, oss specs features. pscale's roadmap is milestones
  with checkable exit criteria, so `docs/milestones/M<n>/`.
- **Who merges:** both let the writing thread merge after an independent review; pscale does the
  same by the owner's standing rule.
- **Coverage:** both hold 95% lines; pstore also 95% regions. pscale starts with lines and adds
  regions with mutation testing.
