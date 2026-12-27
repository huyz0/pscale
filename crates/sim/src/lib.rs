//! The deterministic simulator: every source of nondeterminism a node uses
//! (time, randomness, the network, the disk) behind one seeded,
//! single-threaded world, so a failing seed reproduces exactly.
//!
//! The design is docs/design/test-strategy.md; latencies come from the
//! substrate profiles in `profiles/` (docs/design/substrate.md). A
//! simulated latency only echoes its profile, so it is evidence of structure
//! (hops, fsyncs, quorum waits), never of a latency target.

mod aligned;
pub mod disk;
pub mod entropy;
mod flushed;
pub mod profile;
pub mod scenario;
pub mod time;
pub mod world;

pub use aligned::AlignedBuf;
pub use disk::{DiskStats, LogDisk, SimDisk};
pub use entropy::Entropy;
pub use flushed::FlushBuf;
pub use profile::{Distribution, Profile, ProfileError, S3Class, S3Op};
pub use time::{Clock, SimTime};
pub use world::{Actor, Config, Ctx, NodeId, Trace, World};
