//! Reading a finished file again before anybody relies on it (decision OQ-121): from the sealed bytes, the
//! way readers do, and against what was to be in it. A processor that miscalculates, a bit that flips in
//! memory or a fault of the writer shows here, while what the file is made from is still there.

use crate::block::Walk;
use crate::bound::{Role, db_of};
use crate::crypt::{Cipher, Keyring, SectionKind};
use crate::decode::{open_into, place};
use crate::entry::{EntryRef, Kind, cmp_key};
use crate::error::{Error, Result};
use crate::heads::common_prefix;
use crate::index::{Handle, PartitionView};
use crate::meta::{self, DbRow, DbSection, FilterPart, HEADER_LEN, SstMeta};
use crate::reader::{MAX_BLOCK, MAX_PARTITION};
use crate::ribbon::{Filter, prefix_hash};
use crate::source::{Bufs, Out};
use crate::static_zstd::HeapDecoder;
use crate::sum::{Hashed, Sum};
use crate::zone::{Zone, ZoneExtractor};
use std::cmp::Ordering;

/// What a file was to be made of, summed up by whoever gave it to the writer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Expect {
    /// Its entries.
    pub entries: Sum,
    /// Its range tombstones.
    pub tombstones: Sum,
}

/// Reads the whole of `object`, the file a writer made `meta` for, with `zones`. Fails with
/// [`Error::Unsound`] unless it holds what `expect` says, in order, and every lookup and scan would find
/// each entry: through its filters, its index and its zones. A database whose key is unavailable by now is
/// [`Error::Revoked`].
pub fn check(
    object: &[u8],
    meta: &SstMeta,
    expect: Expect,
    zones: &impl ZoneExtractor,
    keys: &dyn Keyring,
) -> Result<()> {
    let read = Check {
        object,
        meta,
        zones,
        keys,
        block: Kept::default(),
        filter: Kept::default(),
        other: Kept::default(),
        column: Vec::new(),
    };
    match read.whole(expect) {
        // What doesn't decode was written wrong as well.
        Err(Error::Checksum | Error::Crypto) => Err(Error::Unsound("a section does not open")),
        Err(Error::Corrupt(why) | Error::TooLarge(why)) => Err(Error::Unsound(why)),
        done => done,
    }
}

fn same(is: bool, what: &'static str) -> Result<()> {
    if is {
        Ok(())
    } else {
        Err(Error::Unsound(what))
    }
}

/// An [`Out`] whose buffers serve one section after the other.
#[derive(Default)]
struct Kept {
    page: Vec<u8>,
    len: usize,
    scratch: Vec<u8>,
    zstd: Option<HeapDecoder>,
}

impl Kept {
    fn page(&self) -> &[u8] {
        &self.page[..self.len]
    }
}

impl Out for Kept {
    fn scratch(&mut self, len: usize) -> Result<&mut [u8]> {
        self.scratch.resize(len, 0);
        Ok(&mut self.scratch)
    }

    fn page(&mut self, len: usize, work: usize) -> Result<Bufs<'_>> {
        if self.page.len() < len {
            self.page.resize(len, 0);
        }
        self.len = len;
        if work > 0 && self.zstd.is_none() {
            self.zstd = Some(HeapDecoder::new()?);
        }
        Ok(Bufs {
            page: &mut self.page[..len],
            scratch: &mut self.scratch,
            work: &mut [],
            zstd: match work {
                0 => None,
                _ => self.zstd.as_mut().map(HeapDecoder::decoder),
            },
        })
    }
}

struct Check<'a, Z> {
    object: &'a [u8],
    meta: &'a SstMeta,
    zones: &'a Z,
    keys: &'a dyn Keyring,
    block: Kept,
    filter: Kept,
    other: Kept,
    column: Vec<u8>,
}

/// One database's sections, which open under one cipher.
struct Sealed<'a> {
    object: &'a [u8],
    meta: &'a SstMeta,
    row: &'a DbRow,
    cipher: &'a dyn Cipher,
}

impl Sealed<'_> {
    fn open(&self, h: Handle, kind: SectionKind, to: &mut Kept) -> Result<()> {
        let env = usize::try_from(h.offset).ok();
        let env = env.and_then(|at| self.object.get(at..)?.get(..h.len as usize));
        let env = env.ok_or(Error::Unsound("a handle outside the object"))?;
        let max = match kind {
            SectionKind::Block => MAX_BLOCK,
            _ => MAX_PARTITION,
        };
        let at = place(self.meta, self.row, kind, h.offset);
        open_into(env, max, self.cipher, &at, None, to)
    }
}

/// The filter partitions of a database, passed as its keys come.
struct Filters<'s> {
    parts: std::slice::Iter<'s, FilterPart>,
    /// The one that the last key is in.
    now: Option<&'s FilterPart>,
    /// The last key is its last one, or there was none: the next begins another.
    full: bool,
    /// What it is still to be asked for.
    hashes: Vec<u64>,
    /// The last key's prefixes, one for each length that the filters hold.
    prefixes: Vec<Vec<u8>>,
}

impl Filters<'_> {
    /// Takes the next key: into the partition it is in, which begins with it if it is past the last one.
    #[inline]
    fn take(
        &mut self,
        key: &[u8],
        hash: u64,
        lens: &[u8],
        page: &mut Kept,
        sealed: &Sealed<'_>,
    ) -> Result<()> {
        let begins = self.full;
        if begins {
            self.ask(page)?;
            self.now = self.parts.next();
            let next = self.now.filter(|p| p.first_key == key);
            let next = next.ok_or(Error::Unsound("the keys of a filter"))?;
            sealed.open(next.handle, SectionKind::Filter, page)?;
        }
        // It ends with the last key it names, and no later one is in it.
        let last = self.now.map_or(&[][..], |p| &p.last_key);
        self.full = match cmp_key(key, last) {
            Ordering::Less => false,
            Ordering::Equal => true,
            Ordering::Greater => return Err(Error::Unsound("the keys of a filter")),
        };
        self.hashes.push(hash);
        for (last, &len) in self.prefixes.iter_mut().zip(lens) {
            let prefix = &key[..key.len().min(usize::from(len))];
            if begins || last != prefix {
                self.hashes.push(prefix_hash(prefix));
                last.clear();
                last.extend_from_slice(prefix);
            }
        }
        Ok(())
    }

    /// Asks the partition for every hash taken.
    fn ask(&mut self, page: &Kept) -> Result<()> {
        if !self.hashes.is_empty() {
            let filter = Filter::parse(page.page())?;
            let all = self.hashes.iter().all(|&h| filter.may_contain(h));
            same(all, "a filter without one of its keys")?;
            self.hashes.clear();
        }
        Ok(())
    }
}

/// How far the entries of a database have been read.
#[derive(Default)]
struct Read {
    entries: u64,
    sum: Sum,
    first: Vec<u8>,
    /// Where the next block begins.
    at: u64,
    /// The block before says that its last key goes on.
    goes_on: bool,
}

impl<Z: ZoneExtractor> Check<'_, Z> {
    fn whole(mut self, expect: Expect) -> Result<()> {
        let (object, meta) = (self.object, self.meta);
        self.ends()?;
        let (mut found, mut entries) = (Expect::default(), 0);
        let (mut min_ts, mut max_ts) = (u64::MAX, 0);
        let mut at = HEADER_LEN as u64;
        for row in &meta.dbs {
            same(row.data_start == at, "where a database begins")?;
            at = row.data_end;
            let cipher = self
                .keys
                .sst_cipher(row.db_id, row.key_version, meta.sst_id)?;
            let sealed = Sealed {
                object,
                meta,
                row,
                cipher: &*cipher,
            };
            let sec = self.section(&sealed)?;
            let ts = self.database(&sealed, &sec)?;
            let tombs = &sec.tombstones;
            let inside =
                |t: &crate::RangeTombstone| t.start < t.end && db_of(&t.start) == Some(row.db_id);
            same(
                tombs.is_sorted() && tombs.iter().all(inside),
                "range tombstones",
            )?;
            for ts in tombs.iter().map(|t| t.ts).chain(ts.into_iter().flatten()) {
                (min_ts, max_ts) = (min_ts.min(ts), max_ts.max(ts));
            }
            found.entries += sec.sum;
            found.tombstones += Sum::of_tombstones(tombs);
            entries += sec.entries;
        }
        same(at == meta.data_end(), "where the data ends")?;
        same(entries == meta.entries, "the number of entries")?;
        // A merge says that its files are older than what they hold.
        same(meta.min_ts <= min_ts && meta.max_ts == max_ts, "timestamps")?;
        same(found.entries == expect.entries, "the sum of entries")?;
        same(
            found.tombstones == expect.tombstones,
            "the sum of range tombstones",
        )
    }

    /// The header, the directory and the footer: what the object says of itself is what the manifest will
    /// say of it.
    fn ends(&self) -> Result<()> {
        let object = self.object;
        same(object.starts_with(&meta::header()), "the header")?;
        let footer = object.last_chunk::<{ meta::FOOTER_LEN }>();
        let (dir, len) = meta::parse_footer(footer.ok_or(Error::Unsound("the footer"))?)?;
        same(
            len == object.len() as u64 && len == self.meta.object_len,
            "the length",
        )?;
        let env = &object[dir.offset as usize..][..dir.len as usize];
        SstMeta::open_directory(env, self.keys)?;
        let mut ours = Vec::with_capacity(env.len());
        self.meta.encode_directory(&mut ours);
        ours.extend_from_slice(&self.meta.mac);
        same(env[..env.len() - 4] == ours, "the directory")?;
        Ok(())
    }

    /// A database's section, and what the manifest carries of it.
    fn section(&mut self, sealed: &Sealed<'_>) -> Result<DbSection> {
        let (row, h) = (sealed.row, sealed.row.section());
        sealed.open(h, SectionKind::Database, &mut self.other)?;
        let sec = DbSection::decode(self.other.page(), row.meta_start, h.offset)?;
        if let Some(large) = &row.large {
            let stored = &self.object[h.offset as usize..][..h.len as usize];
            same(stored == large.section, "the section in the manifest")?;
            let ends = [
                (&large.start, Role::SstStart, &sec.min_key),
                (&large.end, Role::SstEnd, &sec.max_key),
            ];
            for (bound, role, key) in ends {
                same(
                    bound.open(role, self.keys)? == *key,
                    "the keys in the manifest",
                )?;
            }
        }
        same(row.has_tombstones() != sec.tombstones.is_empty(), "a flag")?;
        let entries = u32::try_from(sec.entries).unwrap_or(u32::MAX);
        same(row.counts.entries == entries, "the entries of a database")?;
        Ok(sec)
    }

    /// Reads every block of a database by way of its index; the least and the greatest timestamp.
    fn database(&mut self, sealed: &Sealed<'_>, sec: &DbSection) -> Result<Option<[u64; 2]>> {
        let row = sealed.row;
        let mut walk = Walk::default();
        let mut read = Read {
            at: row.data_start,
            ..Read::default()
        };
        let mut filters = Filters {
            parts: sec.filters.iter(),
            now: None,
            full: true,
            hashes: Vec::new(),
            prefixes: vec![Vec::new(); self.meta.prefix_lens.len()],
        };
        let mut span: Option<[u64; 2]> = None;
        for part in &sec.index {
            let mut index = std::mem::take(&mut self.other);
            sealed.open(part.handle, SectionKind::Index, &mut index)?;
            let view = PartitionView::parse(index.page())?;
            same(
                view.has_its_prefix()?,
                "what an index partition's keys begin with",
            )?;
            same(!view.is_empty(), "an index partition with no block")?;
            for i in 0..view.len() {
                let [min, max] = self.one(sealed, &view, i, &mut walk, &mut read, &mut filters)?;
                let [least, most] = span.unwrap_or([min, max]);
                span = Some([least.min(min), most.max(max)]);
            }
            same(
                walk.last() == (&part.last_key[..], part.last_ts),
                "a partition's fence",
            )?;
            self.other = index;
        }
        filters.ask(&self.filter)?;
        let ended = filters.full && filters.parts.next().is_none();
        same(ended, "the keys of a filter")?;
        same(
            read.at == row.data_end && !read.goes_on,
            "a block that no index names",
        )?;
        same(
            (read.entries, read.sum) == (sec.entries, sec.sum),
            "a database's sum",
        )?;
        let (last, _) = walk.last();
        same(
            (&read.first[..], last) == (&sec.min_key, &sec.max_key),
            "a database's keys",
        )?;
        let id = row.db_id.to_be_bytes();
        let ours = |key: &[u8]| key.starts_with(&id);
        same(
            span.is_none() || ours(&read.first) && ours(last),
            "another database's keys",
        )?;
        Ok(span)
    }

    /// Reads block `i` of an index partition, and compares what the index says of it; its least and its
    /// greatest timestamp.
    fn one(
        &mut self,
        sealed: &Sealed<'_>,
        view: &PartitionView<'_>,
        i: usize,
        walk: &mut Walk,
        read: &mut Read,
        filters: &mut Filters<'_>,
    ) -> Result<[u64; 2]> {
        let (meta, row) = (self.meta, sealed.row);
        let b = view.block(i, row.data_start, row.data_end)?;
        same(b.handle.offset == read.at, "where a block begins")?;
        read.at = b.handle.end();
        sealed.open(b.handle, SectionKind::Block, &mut self.block)?;
        same(self.block.len == b.size as usize, "a block's size")?;
        let columns = self.zones.columns();
        let mut zones: Vec<Zone> = columns.iter().map(|&c| Zone::new(c)).collect();
        let (lens, begins) = (&meta.prefix_lens[..], read.entries == 0);
        // How many of its first bytes all keys of the block begin with, by its first and last one.
        let mut boundary = [0u8; u8::MAX as usize];
        let mut bound = None;
        let w = walk.block(self.block.page(), |e: &EntryRef<'_>, new_key| {
            let h = Hashed::of(e);
            read.sum += h.sum;
            if bound.is_none() {
                let n = e.key.len().min(usize::from(meta.boundary_len));
                boundary[..n].copy_from_slice(&e.key[..n]);
                bound = Some(n);
                if begins {
                    read.first.extend_from_slice(e.key);
                }
            }
            if new_key {
                filters.take(e.key, h.key, lens, &mut self.filter, sealed)?;
            }
            if e.kind == Kind::Put {
                for (i, z) in zones.iter_mut().enumerate() {
                    self.column.clear();
                    let some = self.zones.extract(e.value, i, &mut self.column);
                    z.observe(some.then_some(&self.column[..]));
                }
            }
            Ok(())
        })?;
        filters.ask(&self.filter)?;
        read.entries += w.entries as u64;
        same(w.goes_on == read.goes_on, "whether a key goes on")?;
        read.goes_on = b.continues();
        same(walk.last() == (b.last_key, b.last_ts), "a block's fence")?;
        same(b.entries as usize == w.entries, "a block's entries")?;
        same(
            (b.min_ts, b.max_ts) == (w.min_ts, w.max_ts),
            "a block's timestamps",
        )?;
        same(columns.is_empty() || b.zones()? == zones, "a block's zones")?;
        if let Some(n) = bound {
            let whole = usize::from(meta.boundary_len);
            let alike = common_prefix(&boundary[..n], b.last_key);
            // A shorter key is alone in its block.
            same(
                alike >= whole || alike == n && n == b.last_key.len(),
                "a block's boundary",
            )?;
        }
        Ok([w.min_ts, w.max_ts])
    }
}

#[cfg(test)]
mod tests;
