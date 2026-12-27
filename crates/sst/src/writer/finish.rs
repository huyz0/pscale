//! The end of a write: each database's metadata region (index partitions, filter partitions,
//! section), the directory with its MAC, and the footer.

use super::{Db, SstWriter};
use crate::bound::{Bound, MAX_ID, Role, db_of};
use crate::codec::Codec;
use crate::crypt::{self, SectionKind};
use crate::error::{Error, Result};
use crate::index::Handle;
use crate::meta::{
    self, Counts, DB_LEN, DbRow, DbSection, FilterPart, IndexPart, Large, ROW_TOMBSTONES,
    SMALL_REGION, SstMeta,
};
use crate::sum::Sum;
use crate::zone::ZoneExtractor;
use std::io::Write;

impl<W: Write, Z: ZoneExtractor> SstWriter<'_, W, Z> {
    /// Writes each database's metadata region, the directory and the footer; returns the
    /// `SstMeta` and the sink.
    pub fn finish(mut self) -> Result<(SstMeta, W)> {
        if !self.block.is_empty() {
            self.flush_block(false)?;
        }
        self.end_db();
        // Tombstones join their database; a database with only tombstones gets a row too.
        let mut tombs = std::mem::take(&mut self.tombstones);
        tombs.sort();
        for t in tombs {
            self.min_ts = self.min_ts.min(t.ts);
            self.max_ts = self.max_ts.max(t.ts);
            let db = db_of(&t.start).expect("checked on add");
            let i = match self.dbs.binary_search_by_key(&db, |d| d.db_id) {
                Ok(i) => i,
                Err(i) => {
                    let key_version = self.keys.current_version(db)?;
                    let cipher = self.keys.sst_cipher(db, key_version, self.sst_id)?;
                    let at = if i == 0 {
                        meta::HEADER_LEN as u64
                    } else {
                        self.dbs[i - 1].data_end
                    };
                    self.dbs.insert(
                        i,
                        Db {
                            db_id: db,
                            key_version,
                            cipher,
                            data_start: at,
                            data_end: at,
                            entries: 0,
                            sum: Sum::default(),
                            counts: Counts::default(),
                            min_key: Vec::new(),
                            max_key: Vec::new(),
                            index: Vec::new(),
                            filters: Vec::new(),
                            tombstones: Vec::new(),
                        },
                    );
                    i
                }
            };
            self.dbs[i].tombstones.push(t);
        }
        let mut rows = Vec::with_capacity(self.dbs.len());
        for di in 0..self.dbs.len() {
            rows.push(self.write_region(di)?);
        }
        let mut m = SstMeta {
            sst_id: self.sst_id,
            object_len: 0,
            entries: self.entries,
            data_bytes: self.data_bytes,
            min_ts: if self.min_ts == u64::MAX {
                0
            } else {
                self.min_ts
            },
            max_ts: self.max_ts,
            codec: self.opts.codec,
            boundary_len: self.opts.boundary_len,
            db_len: DB_LEN,
            prefix_lens: self.opts.prefix_lens.clone(),
            zone_cols: self.zones.columns().to_vec(),
            dbs: rows,
            mac: [0; crypt::MAC_LEN],
        };
        // The directory carries the object's length, which depends on the directory's own
        // length: encode once to learn it (the length field is fixed-width), then for real.
        let mut payload = Vec::new();
        m.encode_directory(&mut payload);
        m.object_len =
            self.offset + (payload.len() + crypt::MAC_LEN + 4) as u64 + meta::FOOTER_LEN as u64;
        payload.clear();
        m.encode_directory(&mut payload);
        m.mac = self.keys.directory_mac(self.sst_id, &payload)?;
        if let Some(sink) = self.digest.as_mut() {
            sink(&payload);
        }
        let mut dir = Vec::with_capacity(payload.len() + crypt::MAC_LEN + 4);
        m.directory_envelope(&mut dir);
        let handle = Handle {
            offset: self.offset,
            len: dir.len() as u32,
        };
        self.write(&dir)?;
        self.write(&meta::footer(handle, m.object_len))?;
        debug_assert_eq!(self.offset, m.object_len);
        self.out.flush().map_err(Error::Write)?;
        Ok((m, self.out))
    }

    /// Seals database `di`'s index partitions, filter partitions and section; returns its row.
    fn write_region(&mut self, di: usize) -> Result<DbRow> {
        let meta_start = self.offset;
        let index = std::mem::take(&mut self.dbs[di].index);
        let mut parts = Vec::with_capacity(index.len());
        for (last_key, last_ts, p) in index {
            let at = self.offset;
            self.seal_at(di, &p, self.opts.codec, SectionKind::Index)?;
            parts.push(IndexPart {
                last_key,
                last_ts,
                handle: Handle {
                    offset: at,
                    len: (self.offset - at) as u32,
                },
            });
        }
        let filters = std::mem::take(&mut self.dbs[di].filters);
        let mut fparts = Vec::with_capacity(filters.len());
        for (first_key, last_key, p) in filters {
            let at = self.offset;
            self.seal_at(di, &p, Codec::None, SectionKind::Filter)?;
            fparts.push(FilterPart {
                first_key,
                last_key,
                handle: Handle {
                    offset: at,
                    len: (self.offset - at) as u32,
                },
            });
        }
        let d = &mut self.dbs[di];
        let section = DbSection {
            entries: d.entries,
            sum: d.sum,
            min_key: std::mem::take(&mut d.min_key),
            max_key: std::mem::take(&mut d.max_key),
            index: parts,
            filters: fparts,
            tombstones: std::mem::take(&mut d.tombstones),
        };
        let mut payload = Vec::new();
        section.encode(&mut payload);
        let at = self.offset;
        self.seal_at(di, &payload, Codec::None, SectionKind::Database)?;
        let meta_len = u32::try_from(self.offset - meta_start)
            .map_err(|_| Error::TooLarge("a database's metadata region over 4 GiB"))?;
        let section_len = (self.offset - at) as u32;
        let d = &self.dbs[di];
        let large = if meta_len > SMALL_REGION && section.has_entries() {
            Some(Large {
                start: Bound::seal(&section.min_key, Role::SstStart, self.keys)?,
                end: Bound::seal(&section.max_key, Role::SstEnd, self.keys)?,
                section: self.sealed.clone(),
            })
        } else {
            None
        };
        debug_assert!(
            large
                .as_ref()
                .is_none_or(|l| l.section.len() == section_len as usize)
        );
        debug_assert!(MAX_ID >= usize::from(DB_LEN));
        Ok(DbRow {
            db_id: d.db_id,
            key_version: d.key_version,
            data_start: d.data_start,
            data_end: d.data_end,
            meta_start,
            meta_len,
            section_len,
            flags: if section.tombstones.is_empty() {
                0
            } else {
                ROW_TOMBSTONES
            },
            counts: Counts {
                entries: u32::try_from(d.entries).unwrap_or(u32::MAX),
                ..d.counts
            },
            large,
        })
    }
}
