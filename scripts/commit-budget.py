#!/usr/bin/env python3
"""The quorum commit's latency, composed from a substrate profile.

    scripts/commit-budget.py profiles/aws-ap-northeast-1.toml [--samples N] [--seed S]
    scripts/commit-budget.py profiles/aws-ap-northeast-1.toml --show

A 4-of-6 commit (docs/design/az-safety-and-reliability.md section 2) is
acknowledged when the leader's own append and three followers' appends are
durable. A follower's append costs a one-way hop, an fsync and a one-way hop
back. So, per commit:

    gateway -> leader  +  window wait  +  max(leader fsync, 3rd fastest
    of the 5 followers)  +  leader -> gateway

as NFR-L1 measures it: from the gateway, which may sit in another AZ than
the leader. The window wait uniform in [0, --window-us] (the group-commit window,
docs/design/txlog-and-buckets.md section 3.1). The script samples that from
the profile's distributions, for every (leader AZ, gateway AZ) pair, and
prints p50, p99 and p99.9 in milliseconds. With --down-az, that AZ's two voters never ack,
so the commit waits for all three remaining followers (the degraded mode of
NFR-L6). After the table it prints what a commit would cost on S3 alone
(options A and C of proposal D1): one PUT's p50 and p99. --show prints every
distribution's points instead, to read against docs/design/substrate.md.

What it is: arithmetic over the profile, seeded, so it reproduces exactly.
What it is not: a measurement. Its output is only as good as the profile,
which is provisional (docs/design/substrate.md), and it leaves out queueing,
CPU, batching effects and the client's own hops. It answers whether the
design can meet NFR-L1 on the published substrate, not whether it does.
"""
import argparse
import bisect
import random
import sys
import tomllib


def sampler(points):
    """Inverse-CDF sampling by linear interpolation between (quantile, value) points."""
    qs = [q for q, _ in points]
    vs = [v for _, v in points]
    if qs[0] != 0.0 or qs[-1] != 1.0 or qs != sorted(qs) or vs != sorted(vs):
        raise ValueError(f"points must run from q=0 to q=1, both ascending: {points}")

    def draw(rng):
        u = rng.random()
        i = max(1, bisect.bisect_right(qs, u))
        i = min(i, len(qs) - 1)
        q0, q1, v0, v1 = qs[i - 1], qs[i], vs[i - 1], vs[i]
        return v0 + (v1 - v0) * (u - q0) / (q1 - q0)

    return draw


def pair(profile, a, b):
    if a == b:
        return sampler(profile["net"]["intra_az"]["points"])
    pairs = profile["net"]["pair"]
    key = f"{a}/{b}" if f"{a}/{b}" in pairs else f"{b}/{a}"
    return sampler(pairs[key]["points"])


def percentile(sorted_values, q):
    return sorted_values[min(len(sorted_values) - 1, int(q * len(sorted_values)))]


def run(profile, leader_az, client_az, samples, seed, window_us, down_az=None):
    """p50, p99 and p99.9 in ms of one commit, seen from a gateway in client_az."""
    rng = random.Random(seed)
    fsync = sampler(profile["disk"]["fsync"]["points"])
    azs = [az for az in profile["azs"] if az != down_az]
    followers = [leader_az] + [az for az in azs if az != leader_az for _ in range(2)]
    hops = [pair(profile, leader_az, az) for az in followers]
    gateway = pair(profile, client_az, leader_az)
    need = 3  # four of six voters: the leader and three followers
    out = []
    for _ in range(samples):
        acks = sorted(h(rng) + fsync(rng) + h(rng) for h in hops)
        quorum = rng.uniform(0, window_us) + max(fsync(rng), acks[need - 1])
        out.append(gateway(rng) + quorum + gateway(rng))
    out.sort()
    return [percentile(out, q) / 1000 for q in (0.5, 0.99, 0.999)]


def show(profile):
    """Every distribution's points, in microseconds, after checking them."""
    print(f"{profile['name']} ({profile['status']}), AZs {', '.join(profile['azs'])}")
    rows = [("net intra_az", profile["net"]["intra_az"])]
    rows += [(f"net {k}", v) for k, v in profile["net"]["pair"].items()]
    rows += [("disk fsync", profile["disk"]["fsync"])]
    rows += [(f"s3 {c} {op}", profile["s3"][c][op]) for c in ("standard", "express") for op in ("put", "get")]
    for name, dist in rows:
        sampler(dist["points"])
        pts = "  ".join(f"q{q:g}={v:g}" for q, v in dist["points"])
        print(f"{name:32} {pts}")


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("profile")
    ap.add_argument("--samples", type=int, default=200_000)
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--window-us", type=float, default=500.0)
    ap.add_argument("--down-az", help="an AZ lost, or 'all' for each in turn: its two voters "
                    "never ack, its gateway sends nothing (NFR-L6)")
    ap.add_argument("--show", action="store_true", help="print the profile's points and stop")
    args = ap.parse_args()
    with open(args.profile, "rb") as f:
        profile = tomllib.load(f)
    if args.show:
        show(profile)
        return 0
    downs = profile["azs"] if args.down_az == "all" else [args.down_az]
    for down in downs:
        if down is not None and down not in profile["azs"]:
            ap.error(f"--down-az {down} is not one of {profile['azs']} or all")
        print(f"commit-budget: {profile['name']} ({profile['status']}), 4 of 6, "
              f"window <= {args.window_us:.0f} us, {args.samples} samples, seed {args.seed}"
              + (f", {down} down" if down else ""))
        print(f"{'leader AZ':12} {'gateway AZ':12} {'p50 ms':>8} {'p99 ms':>8} {'p99.9 ms':>9}")
        live = [a for a in profile["azs"] if a != down]
        for leader in live:
            for client in live:
                p50, p99, p999 = run(profile, leader, client, args.samples, args.seed, args.window_us, down)
                print(f"{leader:12} {client:12} {p50:8.2f} {p99:8.2f} {p999:9.2f}")
    for cls, option in (("express", "A, S3 Express journal"), ("standard", "C, S3 Standard")):
        draw = sampler(profile["s3"][cls]["put"]["points"])
        puts = sorted(draw(rng) for rng in [random.Random(args.seed)] for _ in range(args.samples))
        print(f"option {option}: one PUT alone, p50 {percentile(puts, 0.5) / 1000:.1f} ms, "
              f"p99 {percentile(puts, 0.99) / 1000:.1f} ms")
    return 0


if __name__ == "__main__":
    sys.exit(main())
