# Substrate: the figures the design rests on

**Status:** v1.0, 2026-12-20, provisional. Written for M0 without hardware or a cloud account:
every number below is read from a published measurement or estimated, and tagged so. The
decision to proceed this way, and what replaces it, is OQ-41 in [decisions](../decisions.md).
Tags as in decisions.md: `[src]` read this session from the linked page, `[mem]` background
knowledge not re-checked, `[est]` pscale's arithmetic or judgement.

The machine-readable form is [`profiles/`](../../profiles/README.md): one TOML file per region,
read by `scripts/commit-budget.py` now and by the simulator's latency model from M1. This page
and the profiles must agree; a profile point without a source here is a defect.

## 1. Network between and within AZs

sockperf TCP ping-pong on c7i.large, Amazon Linux 2023, ENA, no placement group, 60 s × 2 runs per
pair, 13 July 2026, reported **one-way** in µs
([classmethod](https://dev.classmethod.jp/articles/tokyo-osaka-az-latency/)) `[src]`:

| Region | Pair (AZ id) | p50 | p99 | p99.9 |
|---|---|---|---|---|
| Tokyo ap-northeast-1 | az1 ↔ az2 | 603.9 | 670.1 | 701.3 |
| Tokyo | az1 ↔ az4 | 844.5 | 911.3 | 951.6 |
| Tokyo | az2 ↔ az4 | 809.2 | 864.9 | 890.4 |
| Tokyo | same AZ | 25.1 | 30.5 | 37.4 |
| Osaka ap-northeast-3 | az1 ↔ az2 | 129.0 | 238.4 | 276.6 |
| Osaka | az1 ↔ az3 | 181.4 | 298.7 | 338.4 |
| Osaka | az2 ↔ az3 | 388.8 | 517.1 | 562.3 |
| Osaka | same AZ | 24.2 | 27.9 | 48.5 |

- netperf means on the same pairs agree within ~5% (Tokyo az1↔az2 round trip 1,150 µs) `[src]`.
- The page gives no minimum or maximum, so each profile's `q = 0` and `q = 1` points are
  `[est]`, chosen to bound sampling a little beyond the measured range; every one is listed in
  §8. Nothing is tested against them.
- **No us-east-1 figure was found with percentiles.** Tokyo is the conservative profile (the
  slowest pairs found); Osaka is the fast one. NFR-L1 already distinguishes regions by whether
  their inter-AZ round trip p99 is ≤ 1 ms. Osaka is borderline: two of its three pairs are under
  1 ms and az2↔az3 is 1.03 ms. Tokyo is well above, 1.34 to 1.82 ms. The budget below is held
  against the stricter 5 ms target for both, so the reading does not move a conclusion.

## 2. Durable append on NVMe

| Figure | Value | Tag |
|---|---|---|
| Instance-store NVMe read, normal | < 50 µs; histogram peak 16–32 µs (i3en.xlarge) | `[src]` [AWS Compute Blog, NVMe statistics](https://aws.amazon.com/blogs/compute/optimize-latency-sensitive-workloads-with-amazon-ec2-detailed-nvme-statistics) |
| Instance-store NVMe write under contention | 1–2 ms, called "elevated" there | same `[src]` |
| i4i.4xlarge average write latency, fio | 2.24 ms at the benchmark's queue depth | `[src]` [Cloud Mercato](https://projector.cloud-mercato.com/projects/aws-new-io-optimized-i4i/latency) |
| Consumer NVMe, QD1 fdatasync | 200–2,000 µs; a few under 20 µs only with barriers off | `[src]` [Freund's gist](https://gist.github.com/anarazel/b527e5317bb7d58483a9858f5f2435ca) |
| **Profile: durable 4–64 KiB append** | p50 40 µs, p90 70, p99 200, p99.9 1,000 | `[est]` |

- **This is the weakest number here.** No published QD1 fdatasync percentile for Nitro SSDs
  (i4i, i7i, i7ie) was found. The profile's p50 assumes a drive with power-loss protection, which
  acknowledges a flush from its capacitor-backed cache (`[mem]`: enterprise drives do; the
  consumer drives in Freund's gist do not, which is why they are 5–50× slower). Its p99.9
  follows AWS's own example of 1–2 ms writes under contention.
- [architecture](../architecture.md) §5.3 holds fsync p99.9 ≤ 0.5 ms under the adversary mix as
  a gate. The profile's 1 ms p99.9 is deliberately worse than the gate, so the commit budget
  below does not lean on the gate holding.

## 3. Object storage latency

| Request | Figure | Tag |
|---|---|---|
| S3 Standard, small objects | "roughly 100–200 ms" consistent small-object latency | `[src]` [AWS performance guide](https://docs.aws.amazon.com/AmazonS3/latest/userguide/optimizing-performance.html) |
| S3 Standard PUT, 500 KB | p50 70 ms, p95 101, p99 137; 100 requests, eu-north-1, March 2025 | `[src]` [topicpartition](https://topicpartition.pages.dev/misc/AWS-S3-PUT-latency-benchmark) |
| S3 Standard GET, 500 KB | p50 26 ms, p95 39, p99 86 | same `[src]` |
| S3 Standard PUT, 2 MB | ~77 ms | `[src]` [Milliscale, arXiv 2603.02108](https://arxiv.org/html/2603.02108v1) |
| S3 Express One Zone PUT, 128–512 KB | ~8 ms; ~22 ms at 2 MB | same `[src]` |
| S3 Express One Zone GET, ≤ 256 KB | ~5 ms | same `[src]` |
| S3 Express One Zone PUT, 4 KB | ~6.4 ms average, ~7 ms p99, same AZ | `[src]` as recorded in [research](../research/s3-native-engines-rust.md) §0.3 |
| **Profile: S3 Express PUT, ≤ 512 KiB** | p50 6 ms, p99 10 ms | `[est]`: the 4 KB p99 of 7 ms, raised toward the ~8 ms average at 128–512 KB |
| **Profile: S3 Express GET, ≤ 256 KiB** | p50 4.5 ms, p99 9 ms | `[est]`: around the ~5 ms figure, with a tail like the PUT's |
| Request rate per partitioned prefix | ≥ 3,500 PUT/COPY/POST/DELETE and 11,000 GET/HEAD per second; 503 SlowDown while S3 scales | `[src]` AWS performance guide |

- The topicpartition run is 100 samples: its p99 is the second-largest value and its p99.9 does
  not exist. The profiles' S3 Standard p50 and p99 are its figures `[src]`; every S3 p99.9,
  `q = 0` and `q = 1` point is `[est]` (§8).
- R7's cold path (≤ 4 sequential S3 rounds in ≤ 300 ms) fits 4 × 26 ms GET p50 with room, and
  3 × 86 ms p99 only just: the request budget of [storage format](storage-format.md) matters
  more than the per-request figure.

## 4. Conditional writes: what the fencing rests on

From the AWS user guide, [conditional writes](https://docs.aws.amazon.com/AmazonS3/latest/userguide/conditional-writes.html) `[src]`:

- `If-None-Match: *` on PutObject, CopyObject and CompleteMultipartUpload: 200 if no object, 412
  if one exists, **409 if a delete succeeded during the write** (retry the PUT; a multipart
  upload must start over).
- `If-Match: <etag>`: 200 on a match, 412 on a mismatch, **404 if the object is missing or a
  concurrent delete won**.
- Of concurrent conditional writes to one key, the first to finish wins; later ones get 412.
- In-progress multipart uploads are invisible to the condition; the completion is checked.
- On a versioned bucket, `If-None-Match` sees only the current version, and a delete marker
  counts as absent.

These are the cases `scripts/s3-conformance.py` probes, all but one: the 409 needs a delete to
win a race inside one request, which a client cannot arrange, so it is not probed; the S3 fake
implements it from the documentation. Against RustFS 1.0.1 all 18 cases agree with AWS's documentation (table in
[M0 VERIFIED](../milestones/M0/VERIFIED.md)); against real S3 it is NOT-RUN until an account
exists. Two consequences for pscale's code, both already in the
[test strategy](test-strategy.md) fault matrix: a 409 is a conflict, never a success, and a
lost response followed by 412 means reading back to recognise one's own write.

## 5. Prices (us-east-1)

| Item | Price | Tag |
|---|---|---|
| S3 Standard storage | $0.023 per GB-month (first 50 TB) | `[mem]` |
| S3 Standard PUT, COPY, POST, LIST | $0.005 per 1,000 | `[mem]` |
| S3 Standard GET | $0.0004 per 1,000 | `[mem]` |
| S3 Express One Zone storage | $0.11 per GB-month (from April 2025) | `[src]` [AWS News Blog](https://aws.amazon.com/blogs/aws/up-to-85-price-reductions-for-amazon-s3-express-one-zone) |
| S3 Express One Zone PUT / GET | $0.00113 / $0.00003 per 1,000 | same `[src]` |
| S3 Express One Zone upload / retrieval | $0.0032 / $0.0006 per GB, on all bytes | same `[src]` |
| Cross-AZ transfer | $0.01 per GB in each direction, so $0.02 per GB moved | `[src]` [Last Week in AWS](https://www.lastweekinaws.com/blog/aws-cross-az-data-transfer-costs-more-than-aws-says) |

These match what proposal §5 and OQ-6 already assume, so no cost figure in the design moves.

## 6. What the figures say about D1

`scripts/commit-budget.py` composes a commit as NFR-L1 measures it, from the gateway: a one-way
hop to the leader, a group-commit wait uniform in [0, 500 µs], the later of the leader's fsync
and the third-fastest of five follower round trips with an fsync each, and the hop back. It runs
every (leader AZ, gateway AZ) pair and, with `--down-az all`, every lost AZ. 200,000 samples,
seed 1, in ms `[est]`; the table keeps the best and the worst pair:

| Profile | Case | p50 | p99 | p99.9 | NFR target, p99 |
|---|---|---|---|---|---|
| Tokyo | gateway in the leader's AZ, best (leader az2) | 1.60 | 1.97 | 2.17 | 7 (NFR-L1, slower AZ links) |
| Tokyo | worst pair (leader az4, gateway az1) | 3.62 | 3.94 | 4.01 | 7 |
| Tokyo | worst AZ lost (az2), worst pair | 3.72 | 4.28 | 5.15 | 10 (NFR-L6) |
| Osaka | gateway in the leader's AZ, best (leader az1) | 0.67 | 0.98 | 1.43 | 5 (NFR-L1) |
| Osaka | worst pair (leader az3, gateway az2) | 1.57 | 2.02 | 2.28 | 5 |
| Osaka | worst AZ lost (az1), worst pair | 1.98 | 2.58 | 3.39 | 10 |

- **D1 (option B) stands on these numbers.** The substrate leaves at least 1.75× headroom under
  NFR-L1 (Tokyo's worst pair, 3.94 against 7 ms) and 2.3× under NFR-L6, for queueing, CPU,
  apply and batching effects, none of which the composition contains. Architecture §5.3's
  budget (≈ 2.8 and ≈ 4.4 ms) adds those as fixed lines and lands in the same place.
- **Option A** (a journal on S3 Express in 3 AZs) spends one Express PUT per commit batch:
  ~7 ms p99 at 4 KB on the sourced figure, 10 ms in the profile. That alone is over the 5 ms
  target and takes the whole 7 ms of a Tokyo-like region before the gateway hops and the batch
  window, so A misses NFR-L1 on latency as well as cost, which confirms OQ-3.
- **S3 Standard on the commit path** (option C) is 70 ms p50: 14× over the target, as the proposal
  said.
- What would overturn this: a measured fsync p99 above ~2 ms, or an inter-AZ p99 above ~2 ms
  one-way, in the region pscale deploys to. Both are named in OQ-41's reopen condition.

## 7. Replacing estimates with measurements

When hardware exists, the same three probes run there, and each profile point is replaced
by a measured one with its environment (instance type, region, AZ ids, date):

1. sockperf ping-pong between every AZ pair and within one AZ, as in §1.
2. fio, QD1, `--fdatasync=1`, 4 KiB and 64 KiB, on the instance store of the node type chosen.
3. `scripts/s3-conformance.py` against a general-purpose bucket and a directory bucket, plus a
   PUT and GET latency run at 4 KiB, 64 KiB and 512 KiB.

## 8. Every profile point

`scripts/commit-budget.py <profile> --show` prints these from the files. Values in µs; `[src]`
points are the measured figures of §1–§3, all others `[est]`.

| Distribution | q0 | q0.5 | q0.9 | q0.99 | q0.999 | q1 |
|---|---|---|---|---|---|---|
| Tokyo intra-AZ | 20 est | 25.1 src | — | 30.5 src | 37.4 src | 80 est |
| Tokyo az1/az2 | 540 est | 603.9 src | — | 670.1 src | 701.3 src | 900 est |
| Tokyo az1/az4 | 780 est | 844.5 src | — | 911.3 src | 951.6 src | 1,200 est |
| Tokyo az2/az4 | 750 est | 809.2 src | — | 864.9 src | 890.4 src | 1,150 est |
| Osaka intra-AZ | 20 est | 24.2 src | — | 27.9 src | 48.5 src | 80 est |
| Osaka az1/az2 | 100 est | 129.0 src | — | 238.4 src | 276.6 src | 400 est |
| Osaka az1/az3 | 150 est | 181.4 src | — | 298.7 src | 338.4 src | 500 est |
| Osaka az2/az3 | 330 est | 388.8 src | — | 517.1 src | 562.3 src | 750 est |
| fsync (both) | 15 est | 40 est | 70 est | 200 est | 1,000 est | 2,000 est |
| S3 Standard PUT (both) | 20,000 est | 70,000 src | — | 137,000 src | 300,000 est | 1,000,000 est |
| S3 Standard GET (both) | 8,000 est | 26,000 src | — | 86,000 src | 200,000 est | 1,000,000 est |
| S3 Express PUT (both) | 3,000 est | 6,000 est | — | 10,000 est | 25,000 est | 100,000 est |
| S3 Express GET (both) | 2,000 est | 4,500 est | — | 9,000 est | 20,000 est | 100,000 est |

