# M0: substrate figures

**Roadmap:** [proposal §10](../../proposal.md): measure cross-AZ RTT, NVMe fsync, S3 and S3
Express latency and conditional-write semantics, and confirm D1 on numbers.
**Amended:** there is no hardware or cloud account yet (owner, 2026-12-20), so M0 sources its
figures from published measurements, labels them provisional, and leaves the hardware run as a
named, repeatable procedure. Decision: OQ-41.

## Serves

- OQ-1 (is a 3-AZ quorum append fast enough), OQ-3 (option A or B), OQ-6 and OQ-13 (cross-AZ
  transfer price), OQ-8 (conditional writes on the object store), OQ-41 (this amendment).
- NFR-L1 and NFR-L6: checked here only as "the substrate leaves headroom"; M3 and M7 measure them.

## Delta

- New: [design/substrate.md](../../design/substrate.md), the sourced figures with tags.
- New: [`profiles/`](../../../profiles/README.md), the figures as per-region latency
  distributions, read by the simulator from M1.
- New: `scripts/commit-budget.py`, a 4-of-6 commit composed from a profile.
- New: `scripts/s3-conformance.py`, a probe of the S3 semantics the fencing rests on. Its table
  becomes the S3 fake's behaviour table when the fake exists.
- Unchanged: every design decision. M0 confirms D1 and OQ-3 and moves no number in the design.

## Acceptance criteria

- AC-1: Every figure in substrate.md carries a `[src]` link, `[mem]` or `[est]` tag, and every
  profile point is in substrate.md §8 with the same value and its tag.
- AC-2: Inter-AZ one-way p50, p99 and p99.9 are recorded for every AZ pair of at least two
  regions, one with a round trip p99 ≤ 1 ms and one above, as NFR-L1 distinguishes them.
- AC-3: `scripts/commit-budget.py` reproduces exactly from a seed and, measured from the gateway
  as NFR-L1 is, gives on both profiles a worst (leader AZ, gateway AZ) p99 at most 1/1.75 of
  NFR-L1's target (7 ms Tokyo, 5 ms Osaka), and with the worst AZ lost at most 1/2 of NFR-L6's
  10 ms: headroom for what the composition leaves out.
- AC-4: On sourced figures, one S3 Express PUT (option A) is at least NFR-L1's 5 ms p99 target on
  its own, and one S3 Standard PUT (option C) is over every target, which confirms D1 and OQ-3
  on latency.
- AC-5: `scripts/s3-conformance.py` runs 18 cases against RustFS on loopback and records, per
  case, AWS's documented result, the observed one and whether they agree.
- AC-6: The same probe against real S3. NOT-RUN until an account exists (OQ-41).
- AC-7: OQ-41 records the decision, the evidence and a measurable reopen condition.

## Test plan

- AC-1: `--show` prints every point; review reads it against substrate.md §8. A predicate check
  would need the doc in a machine format; not worth it for ~70 numbers that change once.
- AC-2: the substrate doc's §1 table, Tokyo and Osaka.
- AC-3: two runs with one seed print identical tables; the table is in substrate.md §6. The
  wrong behaviour caught: a composition that does not count the third follower ack (p99 would
  drop to the single nearest round trip) or ignores the window.
- AC-4: substrate.md §6 against §3's Express and Standard figures.
- AC-5: the probe's own cases each assert AWS's documented status code; a server that answers
  200 to a second `If-None-Match: *` fails `create_present`. The case set covers each statement
  in substrate.md §4 except the 409 on a racing delete, which no client can arrange (§4 says so).
- AC-7: `scripts/check-design.py` requires the summary row, section and `Reopen if:`.

## Request budget

Unchanged: M0 adds no product code. The probe issues about 120 requests a run, to a loopback
server or a test bucket; the substrate doc's §3 request rates bound what real S3 accepts.

## Performance budget

No hot path: M0 adds no product code. Its two scripts are offline tools run at a milestone.
The figures it records are the inputs NFR-L7's benchmarks will be read against, not a benchmark.

## Risks

- The fsync profile is an estimate (substrate.md §2). A measured p99 above ~2 ms moves the
  commit budget by that much, and reopens OQ-41.
- No us-east-1 inter-AZ percentiles were found; Tokyo is used as the slow bound. A deployment
  region slower than Tokyo reopens OQ-41.
- RustFS is not S3. Where it diverges, the probe says so; the fake follows AWS's documented
  behaviour, never RustFS's.

## Tasks

- M0.1: substrate doc, profiles, commit budget, conformance probe, OQ-41 (this PR).
- M0.2: the hardware run of substrate.md §7, when an account exists.
