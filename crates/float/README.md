# pscale-float

`float4_out` and `float8_out` write a `real` or `double precision` as Postgres 17's `float4out` and
`float8out` do with the default `extra_float_digits = 1`, into a buffer the caller owns.

`ryu.rs` is Postgres's variant of Ryu (`src/common/d2s.c`, Ulf Adams): one body for both widths, its
tables of powers of five computed at compile time. Portions Copyright 2018 Ulf Adams, under the
Boost Software License 1.0, as in PostgreSQL.

Requirement: FR-T1. Spec: [types](../../docs/milestones/M3/types/SPEC.md) AC-201.
