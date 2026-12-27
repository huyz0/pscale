# pscale-sim

The deterministic simulator: virtual time, seeded entropy, a simulated network and disk with
latencies drawn from the substrate profiles, and fault injection (loss, duplication, partitions,
crashes). One seed, one single-threaded run, one trace hash: a failing seed reproduces exactly
(NFR-C1).

Design: [test strategy](../../docs/design/test-strategy.md). Latencies:
[substrate](../../docs/design/substrate.md) and [`profiles/`](../../profiles/README.md).

## What is here

| Module | Holds |
|---|---|
| `entropy` | xoshiro256** seeded through splitmix64; `fork` for independent streams |
| `time` | `SimTime`, nanoseconds of virtual time, and the `Clock` trait |
| `profile` | the TOML profiles parsed and checked; inverse-CDF sampling |
| `world` | `World<A: Actor>`: the event queue ordered by `(time, sequence)`, the network and disk effects, faults, the trace and the record of durable writes |
| `flushed` | `FlushBuf`: what one flush of the log writes, its own bytes and those that it borrows, as whole blocks |
| `scenario::quorum` | a 4-of-6 quorum append and its oracle: every commit had four durable copies, by the world's record |

## What is not here yet

The runtime traits for spawning, thread pools, the file system, the object store, KMS and CA,
and a real (non-simulated) implementation of any of them. Each arrives with the first crate that
needs it. A simulated latency echoes its profile: it is evidence of structure (hops, fsyncs,
quorum waits), never of a latency target.
