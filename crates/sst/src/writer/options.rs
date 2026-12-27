//! How an SST is built.

use crate::block::TARGET_BLOCK;
use crate::codec::Codec;
use crate::meta::DB_LEN;

/// The index partition size a partition is cut at.
pub const TARGET_INDEX_PARTITION: usize = 32 * 1024;
/// Hashes (distinct keys and prefixes) a filter partition is cut at: ≤ 64 KiB at 7.35 bits each.
pub const FILTER_PARTITION_KEYS: usize = 64 * 1024;

/// How an SST is built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriterOptions {
    /// Data block codec: lz4 for L0, zstd for compacted levels.
    pub codec: Codec,
    /// Length of the key prefix (`db_id ‖ table_id`) no block spans two values of; at least 8.
    pub boundary_len: u8,
    /// Key prefix lengths the filters also hold, ascending, at most four.
    pub prefix_lens: Vec<u8>,
    /// Uncompressed size data blocks are cut at.
    pub block_size: usize,
    /// Encoded size index partitions are cut at.
    pub index_partition: usize,
    /// Hashes (distinct keys and their prefixes) a filter partition is cut at.
    pub filter_keys: usize,
    /// Whether data blocks ask for head tables (OQ-67): point reads of cached blocks take about a
    /// quarter less time, decoding a block about 2 µs more. Readers take both.
    pub head_tables: bool,
}

impl Default for WriterOptions {
    fn default() -> Self {
        WriterOptions {
            codec: Codec::Lz4,
            boundary_len: DB_LEN,
            prefix_lens: Vec::new(),
            block_size: TARGET_BLOCK,
            index_partition: TARGET_INDEX_PARTITION,
            filter_keys: FILTER_PARTITION_KEYS,
            head_tables: true,
        }
    }
}
