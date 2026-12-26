//! The streaming writer: sorted entries in, SST bytes out to a sink, `SstMeta` back
//! ([SST format](../../../docs/design/sst-format.md), decision OQ-48).
//!
//! Data blocks are sealed and go to the sink as they fill. Each database's index and filter
//! partitions (a few percent of its data) are held as plaintext until `finish`, which seals
//! them into the database's metadata region after the data, with its section last.

use crate::block::{BlockBuilder, TARGET_BLOCK};
use crate::bound::db_of;
use crate::codec::Codec;
use crate::crypt::{self, Cipher, Keyring, Place, SectionKind};
use crate::entry::{self, EntryRef, Kind, MAX_KEY, RangeTombstone};
use crate::error::{Error, Result};
use crate::heads::common_prefix;
use crate::index::{BlockMeta, FLAG_CONTINUES, Handle, assemble};
use crate::meta::{self, Counts, DB_LEN, MAX_PREFIXES, MAX_TOMBSTONE_BYTES, MAX_TOMBSTONES};
use crate::over;
use crate::reader::successor;
use crate::ribbon;
use crate::row::Ended;
use crate::zone::{MAX_ZONE_COLUMNS, Zone, ZoneExtractor};
use std::io::Write;
use std::sync::Arc;

mod finish;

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

/// One database's data and partitions, held until `finish` seals its region.
struct Db {
    db_id: u64,
    key_version: u32,
    cipher: Arc<dyn Cipher>,
    data_start: u64,
    data_end: u64,
    entries: u64,
    counts: Counts,
    min_key: Vec<u8>,
    max_key: Vec<u8>,
    // (last key, last ts, plaintext partition payload)
    index: Vec<(Vec<u8>, u64, Vec<u8>)>,
    // (first key, last key, plaintext filter payload)
    filters: Vec<(Vec<u8>, Vec<u8>, Vec<u8>)>,
    tombstones: Vec<RangeTombstone>,
}

/// Receives, in order, each section's `payload ‖ codec` and then the directory payload: the
/// plaintext a fold record's content digest covers.
pub type DigestSink<'k> = Box<dyn FnMut(&[u8]) + Send + 'k>;

/// Builds one SST into `W`, sealing every section under its database's key.
pub struct SstWriter<'k, W: Write, Z: ZoneExtractor> {
    out: W,
    offset: u64,
    opts: WriterOptions,
    zones: Z,
    keys: &'k dyn Keyring,
    sst_id: u128,
    digest: Option<DigestSink<'k>>,
    block: BlockBuilder,
    open: OpenBlock,
    sealed: Vec<u8>,
    scratch: crate::codec::Scratch,
    col_buf: Vec<u8>,
    part: Vec<u8>,
    part_offsets: Vec<u32>,
    ribbon: ribbon::Scratch,
    filter_first: Vec<u8>,
    filter_keys: usize,
    last_prefix: Vec<Vec<u8>>,
    dbs: Vec<Db>,
    tombstones: Vec<RangeTombstone>,
    tombstone_bytes: usize,
    entries: u64,
    last_kind: Kind,
    ended: Option<Ended>,
    data_bytes: u64,
    min_ts: u64,
    max_ts: u64,
}

impl<W: Write, Z: ZoneExtractor> std::fmt::Debug for SstWriter<'_, W, Z> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SstWriter")
            .field("sst_id", &self.sst_id)
            .field("offset", &self.offset)
            .field("entries", &self.entries)
            .finish()
    }
}

impl<'k, W: Write, Z: ZoneExtractor> SstWriter<'k, W, Z> {
    /// Starts SST `sst_id`: writes the header to `out`. Keys come from `keys`.
    pub fn new(
        mut out: W,
        opts: WriterOptions,
        zones: Z,
        sst_id: u128,
        keys: &'k dyn Keyring,
    ) -> Result<Self> {
        let ok_prefixes = opts.prefix_lens.len() <= MAX_PREFIXES
            && opts.prefix_lens.windows(2).all(|w| w[0] < w[1]);
        // Partitions must stay well under what a reader accepts (4 MiB): one maximal entry
        // over the cut, and a filter at ~7.4 bits a hash.
        let sizes_ok = opts.index_partition <= 1024 * 1024 && opts.filter_keys <= 1024 * 1024;
        if !ok_prefixes
            || !sizes_ok
            || zones.columns().len() > MAX_ZONE_COLUMNS
            || opts.filter_keys == 0
            || opts.boundary_len < DB_LEN
        {
            return Err(Error::TooLarge(
                "prefix lengths, boundary, zone columns or filter partition size",
            ));
        }
        out.write_all(&meta::header()).map_err(Error::Write)?;
        let ncols = zones.columns().len();
        let block = BlockBuilder::limited(opts.block_size).tables(opts.head_tables);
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
            keys,
            sst_id,
            digest: None,
            block,
            sealed: Vec::new(),
            scratch: crate::codec::Scratch::default(),
            col_buf: Vec::with_capacity(if ncols > 0 { 64 } else { 0 }),
            part: Vec::new(),
            part_offsets: Vec::new(),
            ribbon: ribbon::Scratch::default(),
            filter_first: Vec::new(),
            filter_keys: 0,
            dbs: Vec::new(),
            tombstones: Vec::new(),
            tombstone_bytes: 0,
            entries: 0,
            last_kind: Kind::Put,
            ended: None,
            data_bytes: 0,
            min_ts: u64::MAX,
            max_ts: 0,
        })
    }

    /// Feeds the plaintext of every section and of the directory to `sink`, for the fold
    /// record's content digest.
    pub fn with_digest(mut self, sink: DigestSink<'k>) -> Self {
        self.digest = Some(sink);
        self
    }

    /// Counts the SST as no younger than `ts`, though it may hold nothing that old: what it was made
    /// from did, and hid something in an older SST since then. Reads take `min_ts` for a bound only.
    pub fn since(mut self, ts: u64) -> Self {
        self.min_ts = self.min_ts.min(ts);
        self
    }

    /// Bytes the writer holds in memory now: buffers in progress and finished partitions.
    pub fn held(&self) -> usize {
        let parts: usize = self
            .dbs
            .iter()
            .map(|d| {
                d.index.iter().map(|p| p.2.capacity()).sum::<usize>()
                    + d.filters.iter().map(|p| p.2.capacity()).sum::<usize>()
            })
            .sum();
        self.block.size()
            + self.sealed.capacity()
            + self.scratch.capacity()
            + self.part.capacity()
            + self.part_offsets.capacity() * 4
            + self.ribbon.held()
            + self.tombstone_bytes
            + parts
    }

    fn start_db(&mut self, db_id: u64) -> Result<()> {
        let key_version = self.keys.current_version(db_id)?;
        let cipher = self.keys.sst_cipher(db_id, key_version, self.sst_id)?;
        self.dbs.push(Db {
            db_id,
            key_version,
            cipher,
            data_start: self.offset,
            data_end: self.offset,
            entries: 0,
            counts: Counts::default(),
            min_key: Vec::new(),
            max_key: Vec::new(),
            index: Vec::new(),
            filters: Vec::new(),
            tombstones: Vec::new(),
        });
        Ok(())
    }

    /// Adds the next entry; it must sort after the previous one, and its key must start with
    /// an eight-byte database id.
    pub fn add(&mut self, e: EntryRef<'_>) -> Result<()> {
        entry::check(&e)?;
        let Some(db) = db_of(e.key) else {
            return Err(Error::TooLarge("a key shorter than its database id"));
        };
        // One look at both keys tells their order, whether they are one, and what the block
        // need not store again.
        let last = &self.open.last_key[..];
        let common = common_prefix(last, e.key);
        let new_key = self.entries == 0 || common < last.len() || common < e.key.len();
        let rises = match (last.get(common), e.key.get(common)) {
            (Some(a), Some(b)) => a < b,
            (None, None) => e.ts < self.open.last_ts,
            (a, _) => a.is_none(),
        };
        if self.entries > 0 && !rises {
            return Err(Error::OutOfOrder);
        }
        let new_db = self.dbs.last().is_none_or(|d| d.db_id != db);
        if !self.block.is_empty() {
            // A block's keys agree on the boundary's bytes, so its last one stands for its first.
            let b = usize::from(self.opts.boundary_len);
            let crosses = common < b && new_key;
            if crosses || !self.block.fits(&e) {
                self.flush_block(!new_key)?;
            }
        }
        if new_db {
            self.end_db();
            self.start_db(db)?;
        }
        if new_key {
            self.add_filter_key(e.key);
        }
        if self.block.is_empty() {
            self.open.first_key.clear();
            self.open.first_key.extend_from_slice(e.key);
        }
        let d = self.dbs.last_mut().expect("started");
        if d.entries == 0 {
            d.min_key.extend_from_slice(e.key);
        }
        d.entries += 1;
        // Most entries are the only one of their key, and are done with one look.
        let ends = self.ended.is_some() || e.key.len() == over::PREFIX;
        let over = ends && d.counts.over(&mut self.ended, &e, new_key);
        if !over && (!new_key || e.kind == Kind::Delete) {
            d.counts.dead(e.kind, new_key, self.last_kind);
        }
        self.last_kind = e.kind;
        let after = if self.block.is_empty() { 0 } else { common };
        self.block.add_after(&e, after);
        self.open.last_key.truncate(common);
        self.open.last_key.extend_from_slice(&e.key[common..]);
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

    /// Adds a range tombstone, in any order relative to entries. It belongs to the database of
    /// its start and may not reach past that database's keys.
    pub fn add_tombstone(&mut self, t: RangeTombstone) -> Result<()> {
        if t.start >= t.end || t.start.len() > MAX_KEY || t.end.len() > MAX_KEY {
            return Err(Error::Corrupt("range tombstone bounds"));
        }
        if db_of(&t.start).is_none() {
            return Err(Error::TooLarge(
                "a tombstone start shorter than its database id",
            ));
        }
        if successor(&t.start[..usize::from(DB_LEN)]).is_some_and(|s| t.end > s) {
            return Err(Error::TooLarge(
                "a range tombstone that leaves its database",
            ));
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

    /// Seals `payload` at the current offset under database `di`'s key.
    fn seal_at(
        &mut self,
        di: usize,
        payload: &[u8],
        codec: Codec,
        kind: SectionKind,
    ) -> Result<()> {
        let d = &self.dbs[di];
        let place = Place {
            sst_id: self.sst_id,
            db_id: d.db_id,
            key_version: d.key_version,
            kind,
            offset: self.offset,
        };
        let cipher = Arc::clone(&d.cipher);
        self.sealed.clear();
        crypt::seal_section(
            &mut self.sealed,
            payload,
            codec,
            &mut self.scratch,
            &*cipher,
            &place,
            self.digest
                .as_deref_mut()
                .map(|d| d as &mut dyn FnMut(&[u8])),
        )?;
        let sealed = std::mem::take(&mut self.sealed);
        let r = self.write(&sealed);
        self.sealed = sealed;
        r
    }

    fn flush_block(&mut self, continues: bool) -> Result<()> {
        let di = self.dbs.len() - 1;
        let start = self.offset;
        let mut block = std::mem::take(&mut self.block);
        let size = block.size() as u32;
        let payload = block.finish();
        let r = self.seal_at(di, payload, self.opts.codec, SectionKind::Block);
        self.block = block;
        r?;
        let handle = Handle {
            offset: start,
            len: (self.offset - start) as u32,
        };
        self.data_bytes += u64::from(handle.len);
        self.dbs[di].data_end = self.offset;
        let fresh: Vec<Zone> = self.zones.columns().iter().map(|&c| Zone::new(c)).collect();
        let meta = BlockMeta {
            last_key: self.open.last_key.clone(),
            last_ts: self.open.last_ts,
            handle,
            size,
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
            self.flush_index(meta.last_key.clone(), meta.last_ts);
        }
        self.open.last_key = meta.last_key;
        Ok(())
    }

    fn flush_index(&mut self, last_key: Vec<u8>, last_ts: u64) {
        let mut p = Vec::new();
        assemble(&self.part, &self.part_offsets, &mut p);
        let d = self.dbs.last_mut().expect("a database");
        d.index.push((last_key, last_ts, p));
        self.part.clear();
        self.part_offsets.clear();
    }

    fn add_filter_key(&mut self, key: &[u8]) {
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
    }

    fn flush_filter(&mut self) {
        let mut payload = Vec::new();
        ribbon::build(&mut self.ribbon, &mut payload);
        let d = self.dbs.last_mut().expect("a database");
        d.filters.push((
            std::mem::take(&mut self.filter_first),
            self.open.last_key.clone(),
            payload,
        ));
        self.ribbon.hashes.clear();
        self.filter_keys = 0;
    }

    /// Closes the current database: its last block, index partition and filter partition.
    fn end_db(&mut self) {
        if self.dbs.is_empty() {
            return;
        }
        if !self.part_offsets.is_empty() {
            self.flush_index(self.open.last_key.clone(), self.open.last_ts);
        }
        if self.filter_keys > 0 {
            self.flush_filter();
        }
        let last = self.open.last_key.clone();
        let d = self.dbs.last_mut().expect("a database");
        if d.entries > 0 {
            d.max_key = last;
        }
    }
}
