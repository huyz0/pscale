//! Storage work on a bucket's SSTs that consumes its log: compaction ([`compact`]).
//!
//! Sans-I/O: SSTs are read through [`pscale_sst::Sections`] and written to the caller's sinks;
//! the caller PUTs, CASes the manifest and holds the horizon's contract (decision OQ-54).

pub mod compact;
