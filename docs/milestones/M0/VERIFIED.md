# M0 verified

Run 2026-12-20 in a cloud container (4 vCPU), no AWS account. Every figure is provisional (OQ-41).

- AC-1: `scripts/commit-budget.py profiles/aws-ap-northeast-1.toml --show` and the same for `aws-ap-northeast-3.toml` printed every point after checking it ascends from q=0 to q=1; each matched design/substrate.md §8 with its tag, read side by side in review.
- AC-2: `scripts/commit-budget.py profiles/aws-ap-northeast-3.toml --show` printed three Osaka pairs (round trip p99 0.48–1.03 ms) and the Tokyo profile three pairs (1.34–1.82 ms), the cited sockperf figures.
- AC-3: `scripts/commit-budget.py profiles/aws-ap-northeast-1.toml` run twice printed identical tables. Worst (leader, gateway) p99: Tokyo 3.94 ms (7 / 1.75 = 4.0), Osaka 2.02 ms (5 / 1.75 = 2.86); with `--down-az all`, worst 4.28 ms (Tokyo, az2 lost) and 2.58 ms (Osaka, az1 lost), under 5 ms. substrate.md §6.
- AC-4: `scripts/commit-budget.py profiles/aws-ap-northeast-1.toml` printed option A (one S3 Express PUT) at p99 10.0 ms on the estimated profile and option C (S3 Standard) at 137.2 ms; the sourced Express figure, 7 ms p99 at 4 KB (substrate.md §3), is over 5 ms on its own.
- AC-5: `scripts/s3-conformance.py --endpoint http://127.0.0.1:9100 --access-key rustfsadmin --secret-key rustfsadmin --bucket pscale-conformance --label rustfs-1.0.1 --json docs/milestones/M0/s3-conformance-rustfs-1.0.1.json` against RustFS 1.0.1 (built from crates.io, one volume on loopback) printed 18/18 cases agree and exited 0; the per-case table is [s3-conformance-rustfs-1.0.1.json](s3-conformance-rustfs-1.0.1.json). Both 16-way races gave exactly one 200 and fifteen 412s, no 409.
- AC-6: NOT-RUN: no AWS account (OQ-41); the procedure is substrate.md §7.
- AC-7: `scripts/check-design.py` passes with OQ-41's row, section and reopen condition.
