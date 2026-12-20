//! The streaming writer: sorted entries in, SST bytes out to a sink, `SstMeta` back
//! ([SST format](../../../docs/design/sst-format.md)).
//!
//! Data blocks go to the sink as they fill. Only the finished index and filter partitions
//! (a few percent of the data) and the partitions in progress are held until `finish`.

use crate::block::{BlockBuilder, TARGET_BLOCK};
use crate::codec::{self, Codec, put_varint};
use crate::entry::{self, EntryRef, Kind, MAX_KEY, RangeTombstone, cmp_entry};
use crate::error::{Error, Result};
use crate::index::{BlockMeta, FLAG_CONTINUES, Handle};
use crate::meta::{
    self, FilterPart, IndexPart, MAX_PREFIXES, MAX_TOMBSTONE_BYTES, MAX_TOMBSTONES, SstMeta,
};
use crate::ribbon;
use crate::zone::{MAX_ZONE_COLUMNS, Zone, ZoneExtractor};
use std::cmp::Ordering;
use std::io::Write;

/// The index partition size a partition is cut at.
pub const TARGET_INDEX_PARTITION: usize = 32 * 1024;
/// Hashes (distinct keys and prefixes) a filter partition is cut at: ≤ 64 KiB at 7.35 bits each.
pub const FILTER_PARTITION_KEYS: usize = 64 * 1024;

/// How an SST is built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriterOptions {
    /// Data block codec: lz4 for L0, zstd for compacted levels.
    pub codec: Codec,
    /// Length of the key prefix (`db_id ‖ table_id`) no block spans two values of.
    pub boundary_len: u8,
    /// Key prefix lengths the filters also hold, ascending, at most four.
    pub prefix_lens: Vec<u8>,
    /// Uncompressed size data blocks are cut at.
    pub block_size: usize,
    /// Encoded size index partitions are cut at.
    pub index_partition: usize,
    /// Hashes (distinct keys and their prefixes) a filter partition is cut at.
    pub filter_keys: usize,
}

impl Default for WriterOptions {
    fn default() -> Self {
        WriterOptions {
            codec: Codec::Lz4,
            boundary_len: 0,
            prefix_lens: Vec::new(),
            block_size: TARGET_BLOCK,
            index_partition: TARGET_INDEX_PARTITION,
            filter_keys: FILTER_PARTITION_KEYS,
        }
    }
}

/// The current block's fields that go into its index entry.
#[derive(Debug)]
struct OpenBlock {
    first_key: Vec<u8>,
    last_key: Vec<u8>,
    last_ts: u64,
    min_ts: u64,
    max_ts: u64,
    zones: Vec<Zone>,
}

/// Builds one SST into `W`.
#[derive(Debug)]
pub struct SstWriter<W: Write, Z: ZoneExtractor> {
    out: W,
    offset: u64,
    opts: WriterOptions,
    zones: Z,
    block: BlockBuilder,
    open: OpenBlock,
    sealed: Vec<u8>,
    scratch: Vec<u8>,
    col_buf: Vec<u8>,
    // Index partitions: the one in progress, then the finished ones (offsets relative).
    part: Vec<u8>,
    part_offsets: Vec<u32>,
    index_buf: Vec<u8>,
    index: Vec<IndexPart>,
    // Filter partitions: the one in progress, then the finished ones (offsets relative).
    ribbon: ribbon::Scratch,
    filter_first: Vec<u8>,
    filter_keys: usize,
    last_prefix: Vec<Vec<u8>>,
    filter_buf: Vec<u8>,
    filters: Vec<FilterPart>,
    tombstones: Vec<RangeTombstone>,
    tombstone_bytes: usize,
    entries: u64,
    data_bytes: u64,
    min_key: Vec<u8>,
    min_ts: u64,
    max_ts: u64,
}

impl<W: Write, Z: ZoneExtractor> SstWriter<W, Z> {
    /// Starts an SST: writes the header to `out`.
    pub fn new(mut out: W, opts: WriterOptions, zones: Z) -> Result<Self> {
        let ok_prefixes = opts.prefix_lens.len() <= MAX_PREFIXES
            && opts.prefix_lens.windows(2).all(|w| w[0] < w[1]);
        // Partitions must stay well under what a reader accepts (4 MiB): one maximal entry
        // over the cut, and a filter at ~7.4 bits a hash.
        let sizes_ok = opts.index_partition <= 1024 * 1024 && opts.filter_keys <= 1024 * 1024;
        if !ok_prefixes
            || !sizes_ok
            || zones.columns().len() > MAX_ZONE_COLUMNS
            || opts.filter_keys == 0
        {
            return Err(Error::TooLarge(
                "prefix lengths, zone columns or filter partition size",
            ));
        }
        out.write_all(&meta::header()).map_err(Error::Write)?;
        let ncols = zones.columns().len();
        Ok(SstWriter {
            out,
            offset: meta::HEADER_LEN as u64,
            last_prefix: vec![Vec::new(); opts.prefix_lens.len()],
            open: OpenBlock {
                first_key: Vec::new(),
                last_key: Vec::new(),
                last_ts: 0,
                min_ts: u64::MAX,
                max_ts: 0,
                zones: zones.columns().iter().map(|&c| Zone::new(c)).collect(),
            },
            opts,
            zones,
            block: BlockBuilder::new(),
            sealed: Vec::new(),
            scratch: Vec::new(),
            col_buf: Vec::with_capacity(if ncols > 0 { 64 } else { 0 }),
            part: Vec::new(),
            part_offsets: Vec::new(),
            index_buf: Vec::new(),
            index: Vec::new(),
            ribbon: ribbon::Scratch::default(),
            filter_first: Vec::new(),
            filter_keys: 0,
            filter_buf: Vec::new(),
            filters: Vec::new(),
            tombstones: Vec::new(),
            tombstone_bytes: 0,
            entries: 0,
            data_bytes: 0,
            min_key: Vec::new(),
            min_ts: u64::MAX,
            max_ts: 0,
        })
    }

    /// Bytes the writer holds in memory now: buffers in progress and finished partitions.
    pub fn held(&self) -> usize {
        self.block.size()
            + self.sealed.capacity()
            + self.scratch.capacity()
            + self.part.capacity()
            + self.part_offsets.capacity() * 4
            + self.index_buf.capacity()
            + self.filter_buf.capacity()
            + self.ribbon.held()
            + self.tombstone_bytes
    }

    /// Adds the next entry; it must sort after the previous one.
    pub fn add(&mut self, e: EntryRef<'_>) -> Result<()> {
        entry::check(&e)?;
        if self.entries > 0
            && cmp_entry(&self.open.last_key, self.open.last_ts, e.key, e.ts) != Ordering::Less
        {
            return Err(Error::OutOfOrder);
        }
        let new_key = self.entries == 0 || self.open.last_key != e.key;
        if !self.block.is_empty() {
            let b = usize::from(self.opts.boundary_len);
            let crosses = e.key.len().min(b) != self.open.first_key.len().min(b)
                || e.key[..e.key.len().min(b)]
                    != self.open.first_key[..self.open.first_key.len().min(b)];
            if crosses || self.block.size() + BlockBuilder::growth(&e) > self.opts.block_size {
                self.flush_block(!new_key)?;
            }
        }
        if new_key {
            self.add_filter_key(e.key)?;
        }
        if self.block.is_empty() {
            self.open.first_key.clear();
            self.open.first_key.extend_from_slice(e.key);
        }
        if self.entries == 0 {
            self.min_key.extend_from_slice(e.key);
        }
        self.block.add(&e);
        self.open.last_key.clear();
        self.open.last_key.extend_from_slice(e.key);
        self.open.last_ts = e.ts;
        self.open.min_ts = self.open.min_ts.min(e.ts);
        self.open.max_ts = self.open.max_ts.max(e.ts);
        if e.kind == Kind::Put {
            for (i, z) in self.open.zones.iter_mut().enumerate() {
                self.col_buf.clear();
                let present = self.zones.extract(e.value, i, &mut self.col_buf);
                z.observe(present.then_some(self.col_buf.as_slice()));
            }
        }
        self.entries += 1;
        Ok(())
    }

    /// Adds a range tombstone, in any order relative to entries.
    pub fn add_tombstone(&mut self, t: RangeTombstone) -> Result<()> {
        if t.start >= t.end || t.start.len() > MAX_KEY || t.end.len() > MAX_KEY {
            return Err(Error::Corrupt("range tombstone bounds"));
        }
        let bytes = t.start.len() + t.end.len() + 8;
        if self.tombstones.len() == MAX_TOMBSTONES
            || self.tombstone_bytes + bytes > MAX_TOMBSTONE_BYTES
        {
            return Err(Error::TooLarge("range tombstones: cut a new SST"));
        }
        self.tombstone_bytes += bytes;
        self.tombstones.push(t);
        Ok(())
    }

    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.out.write_all(bytes).map_err(Error::Write)?;
        self.offset += bytes.len() as u64;
        Ok(())
    }

    fn flush_block(&mut self, continues: bool) -> Result<()> {
        self.sealed.clear();
        codec::seal(
            &mut self.sealed,
            self.block.finish(),
            self.opts.codec,
            &mut self.scratch,
        );
        let handle = Handle {
            offset: self.offset,
            len: self.sealed.len() as u32,
        };
        let sealed = std::mem::take(&mut self.sealed);
        self.write(&sealed)?;
        self.sealed = sealed;
        self.data_bytes += u64::from(handle.len);
        let fresh: Vec<Zone> = self.zones.columns().iter().map(|&c| Zone::new(c)).collect();
        let meta = BlockMeta {
            last_key: self.open.last_key.clone(),
            last_ts: self.open.last_ts,
            handle,
            entries: self.block.len() as u32,
            min_ts: self.open.min_ts,
            max_ts: self.open.max_ts,
            flags: if continues { FLAG_CONTINUES } else { 0 },
            zones: std::mem::replace(&mut self.open.zones, fresh),
        };
        self.min_ts = self.min_ts.min(meta.min_ts);
        self.max_ts = self.max_ts.max(meta.max_ts);
        self.open.min_ts = u64::MAX;
        self.open.max_ts = 0;
        self.block.reset();
        self.part_offsets.push(self.part.len() as u32);
        meta.encode(&mut self.part);
        if self.part.len() >= self.opts.index_partition {
            self.flush_index(meta.last_key, meta.last_ts);
        } else {
            self.open.last_key = meta.last_key;
        }
        Ok(())
    }

    fn flush_index(&mut self, last_key: Vec<u8>, last_ts: u64) {
        self.scratch.clear();
        put_varint(&mut self.scratch, self.part_offsets.len() as u64);
        let head = self.scratch.len() as u32;
        self.scratch.extend_from_slice(&self.part);
        for o in &self.part_offsets {
            self.scratch.extend_from_slice(&(head + o).to_le_bytes());
        }
        let offset = self.index_buf.len() as u64;
        let payload = std::mem::take(&mut self.scratch);
        codec::seal(
            &mut self.index_buf,
            &payload,
            self.opts.codec,
            &mut self.sealed,
        );
        self.scratch = payload;
        let len = (self.index_buf.len() as u64 - offset) as u32;
        self.open.last_key.clone_from(&last_key);
        self.index.push(IndexPart {
            last_key,
            last_ts,
            handle: Handle { offset, len },
        });
        self.part.clear();
        self.part_offsets.clear();
    }

    fn add_filter_key(&mut self, key: &[u8]) -> Result<()> {
        if self.filter_keys > 0 && self.ribbon.hashes.len() >= self.opts.filter_keys {
            self.flush_filter();
        }
        if self.filter_keys == 0 {
            self.filter_first.clear();
            self.filter_first.extend_from_slice(key);
            self.last_prefix.iter_mut().for_each(Vec::clear);
        }
        self.ribbon.hashes.push(ribbon::key_hash(key));
        for (i, &p) in self.opts.prefix_lens.iter().enumerate() {
            let p = &key[..key.len().min(usize::from(p))];
            if self.filter_keys == 0 || self.last_prefix[i] != p {
                self.ribbon.hashes.push(ribbon::prefix_hash(p));
                self.last_prefix[i].clear();
                self.last_prefix[i].extend_from_slice(p);
            }
        }
        self.filter_keys += 1;
        Ok(())
    }

    fn flush_filter(&mut self) {
        self.scratch.clear();
        ribbon::build(&mut self.ribbon, &mut self.scratch);
        let offset = self.filter_buf.len() as u64;
        let payload = std::mem::take(&mut self.scratch);
        codec::seal(
            &mut self.filter_buf,
            &payload,
            Codec::None,
            &mut self.sealed,
        );
        self.scratch = payload;
        let len = (self.filter_buf.len() as u64 - offset) as u32;
        self.filters.push(FilterPart {
            first_key: std::mem::take(&mut self.filter_first),
            last_key: self.open.last_key.clone(),
            handle: Handle { offset, len },
        });
        self.ribbon.hashes.clear();
        self.filter_keys = 0;
    }

    /// Writes the index and filter partitions, the top index and the footer; returns the top
    /// index and the sink.
    pub fn finish(mut self) -> Result<(SstMeta, W)> {
        let last_key = self.open.last_key.clone();
        if !self.block.is_empty() {
            self.flush_block(false)?;
        }
        if !self.part_offsets.is_empty() {
            self.flush_index(last_key.clone(), self.open.last_ts);
        }
        self.open.last_key.clone_from(&last_key);
        if self.filter_keys > 0 {
            self.flush_filter();
        }
        let base = self.offset;
        for p in &mut self.index {
            p.handle.offset += base;
        }
        let index_buf = std::mem::take(&mut self.index_buf);
        self.write(&index_buf)?;
        let base = self.offset;
        for p in &mut self.filters {
            p.handle.offset += base;
        }
        let filter_buf = std::mem::take(&mut self.filter_buf);
        self.write(&filter_buf)?;
        self.tombstones.sort();
        for t in &self.tombstones {
            self.min_ts = self.min_ts.min(t.ts);
            self.max_ts = self.max_ts.max(t.ts);
        }
        let mut m = SstMeta {
            object_len: 0,
            entries: self.entries,
            data_bytes: self.data_bytes,
            min_key: std::mem::take(&mut self.min_key),
            max_key: if self.entries > 0 {
                last_key
            } else {
                Vec::new()
            },
            min_ts: if self.min_ts == u64::MAX {
                0
            } else {
                self.min_ts
            },
            max_ts: self.max_ts,
            codec: self.opts.codec,
            boundary_len: self.opts.boundary_len,
            prefix_lens: self.opts.prefix_lens.clone(),
            zone_cols: self.zones.columns().to_vec(),
            index: std::mem::take(&mut self.index),
            filters: std::mem::take(&mut self.filters),
            tombstones: std::mem::take(&mut self.tombstones),
        };
        // The top index carries the object's length, which depends on the top index's own
        // length: encode once to learn it (the length field is fixed-width), then for real.
        let mut payload = Vec::new();
        m.encode(&mut payload);
        let mut top = Vec::with_capacity(payload.len() + codec::ENVELOPE_TRAILER);
        codec::seal(&mut top, &payload, Codec::None, &mut Vec::new());
        m.object_len = self.offset + top.len() as u64 + meta::FOOTER_LEN as u64;
        payload.clear();
        m.encode(&mut payload);
        top.clear();
        codec::seal(&mut top, &payload, Codec::None, &mut Vec::new());
        let handle = Handle {
            offset: self.offset,
            len: top.len() as u32,
        };
        self.write(&top)?;
        self.write(&meta::footer(handle, m.object_len))?;
        debug_assert_eq!(self.offset, m.object_len);
        self.out.flush().map_err(Error::Write)?;
        Ok((m, self.out))
    }
}
