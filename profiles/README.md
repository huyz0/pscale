# Substrate profiles

One TOML file per region: the latency distributions of the network between and within AZs, a
durable NVMe append, and S3 Standard and S3 Express requests. Every value is a list of
`[quantile, value]` points from quantile 0 to 1, values in microseconds; a sampler interpolates
linearly between them.

| File | Region | Status |
|---|---|---|
| `aws-ap-northeast-1.toml` | Tokyo: the slowest published AZ pairs, the conservative profile | provisional |
| `aws-ap-northeast-3.toml` | Osaka: the fast profile, inter-AZ round trip p99 0.48 to 1.03 ms (borderline for NFR-L1's 1 ms split) | provisional |

Provisional means sourced from published measurements and estimates, not measured by pscale. The
sources, and which points are estimates, are in
[docs/design/substrate.md](../docs/design/substrate.md); the two must agree.

Readers: `scripts/commit-budget.py` (the 4-of-6 commit composed from a profile) and the
simulator's latency model.
