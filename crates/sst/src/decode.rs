//! The decode hooks a reader hands to [`crate::source::Sections`]: each opens a section's stored
//! bytes in the [`Out`]'s scratch (CRC, keyring, tag) and writes its page (codec, and for a
//! database section its position table), so plaintext lives only where the `Out` keeps it: in a
//! cache's managed pages, never on the heap.

use crate::codec::Codec;
use crate::crypt::{Keyring, Payload, Place, SectionKind, open_in_place};
use crate::error::{Error, Result};
use crate::index::Handle;
use crate::meta::{DbRow, SstMeta};
use crate::reader::MAX_PARTITION;
use crate::region;
use crate::section;
use crate::source::{Bufs, Out};
use std::ops::Range;

/// The decode hook for bytes stored in the clear (the directory): copied as they are.
pub(crate) fn raw(_: Handle, env: &[u8], out: &mut dyn Out) -> Result<()> {
    out.page(env.len(), 0)?.page.copy_from_slice(env);
    Ok(())
}

pub(crate) fn place(meta: &SstMeta, row: &DbRow, kind: SectionKind, offset: u64) -> Place {
    Place {
        sst_id: meta.sst_id,
        db_id: row.db_id,
        key_version: row.key_version,
        kind,
        offset,
    }
}

/// Opens `env` in scratch and writes its payload as the page, followed by a database section's
/// position table when `table` gives the section's partition bounds, and a block's or an index
/// partition's heads.
pub(crate) fn open_into(
    env: &[u8],
    max: usize,
    cipher: &dyn crate::crypt::Cipher,
    place: &Place,
    table: Option<(u64, u64)>,
    out: &mut dyn Out,
) -> Result<()> {
    let s = out.scratch_from(env)?;
    let n = open_in_place(s, cipher, place)?;
    let p = Payload::of_section(place.kind, &s[..n], max)?;
    let extra = match table {
        Some((lo, hi)) => section_extra(&s[..n], &p, lo, hi)?,
        None => p.room,
    };
    let Bufs {
        page,
        scratch: s,
        work,
        mut zstd,
    } = out.page(p.len + extra, p.work())?;
    p.write_to(&s[..n], &mut page[..p.len], work, zstd.as_mut())?;
    if let Some((lo, hi)) = table {
        section::write_table(page, p.len, lo, hi)?;
    }
    place.kind.fill(page, p.len)
}

/// A database section is stored uncompressed (the writer never compresses one), so its table is
/// sized from the opened plaintext before the page is asked for.
fn section_extra(plain: &[u8], p: &Payload, lo: u64, hi: u64) -> Result<usize> {
    if p.codec != Codec::None {
        return Err(Error::Corrupt("a compressed database section"));
    }
    section::table_len(&plain[..p.len], lo, hi)
}

/// The decode hook for one section of `row`: CRC, keyring, tag, codec.
pub(crate) fn section_decoder<'a>(
    meta: &'a SstMeta,
    row: &'a DbRow,
    keys: &'a dyn Keyring,
    kind: SectionKind,
    max: usize,
) -> impl Fn(Handle, &[u8], &mut dyn Out) -> Result<()> + Sync + 'a {
    move |h: Handle, env: &[u8], out: &mut dyn Out| {
        let cipher = keys.sst_cipher(row.db_id, row.key_version, meta.sst_id)?;
        open_into(
            env,
            max,
            &*cipher,
            &place(meta, row, kind, h.offset),
            None,
            out,
        )
    }
}

/// The decode hook for a large database's section: opened, then its position table appended.
pub(crate) fn database_decoder<'a>(
    meta: &'a SstMeta,
    row: &'a DbRow,
    keys: &'a dyn Keyring,
) -> impl Fn(Handle, &[u8], &mut dyn Out) -> Result<()> + Sync + 'a {
    move |h: Handle, env: &[u8], out: &mut dyn Out| {
        let cipher = keys.sst_cipher(row.db_id, row.key_version, meta.sst_id)?;
        let p = place(meta, row, SectionKind::Database, h.offset);
        let bounds = (row.meta_start, row.section().offset);
        open_into(env, MAX_PARTITION, &*cipher, &p, Some(bounds), out)
    }
}

/// One part of a region being opened: where it is, and what its plaintext holds.
struct Part {
    kind: SectionKind,
    offset: u64,
    slot: Range<usize>,
    plain: usize,
    payload: Payload,
}

impl Part {
    /// Bytes it takes in the page.
    fn len(&self) -> usize {
        self.payload.len + self.payload.room
    }
}

/// The decode hook for a small database's whole metadata region: its section and every
/// partition, each opened in place in one scratch the size of the region, then written into one
/// region page.
pub(crate) fn region_decoder<'a>(
    meta: &'a SstMeta,
    row: &'a DbRow,
    keys: &'a dyn Keyring,
) -> impl Fn(Handle, &[u8], &mut dyn Out) -> Result<()> + Sync + 'a {
    move |h: Handle, env: &[u8], out: &mut dyn Out| {
        let cipher = keys.sst_cipher(row.db_id, row.key_version, meta.sst_id)?;
        let slot = |offset: u64, len: u32| -> Result<Range<usize>> {
            let at = offset
                .checked_sub(h.offset)
                .and_then(|a| usize::try_from(a).ok())
                .ok_or(Error::Corrupt("region part outside the region"))?;
            let end = at + len as usize;
            if end > env.len() {
                return Err(Error::Corrupt("region part outside the region"));
            }
            Ok(at..end)
        };
        let s = out.scratch_from(env)?;
        let open = |s: &mut [u8], kind, offset, slot: Range<usize>| -> Result<Part> {
            let p = place(meta, row, kind, offset);
            let plain = open_in_place(&mut s[slot.clone()], &*cipher, &p)?;
            let payload =
                Payload::of_section(kind, &s[slot.start..slot.start + plain], MAX_PARTITION)?;
            Ok(Part {
                kind,
                offset,
                slot,
                plain,
                payload,
            })
        };
        let sh = row.section();
        let sec = open(
            s,
            SectionKind::Database,
            sh.offset,
            slot(sh.offset, sh.len)?,
        )?;
        let sec_plain = &s[sec.slot.start..sec.slot.start + sec.plain];
        let (lo, hi) = (row.meta_start, sh.offset);
        let extra = section_extra(sec_plain, &sec.payload, lo, hi)?;
        let mut handles: Vec<(Handle, SectionKind)> = Vec::new();
        section::partitions(&sec_plain[..sec.payload.len], lo, hi, &mut |h, filter| {
            let kind = if filter {
                SectionKind::Filter
            } else {
                SectionKind::Index
            };
            handles.push((h, kind));
        })?;
        handles.sort_unstable_by_key(|(h, _)| h.offset);
        let mut parts = Vec::with_capacity(handles.len() + 1);
        let mut end = 0;
        for (ph, kind) in handles {
            if ph.offset < end {
                return Err(Error::Corrupt("overlapping partitions"));
            }
            end = ph.offset + u64::from(ph.len);
            parts.push(open(s, kind, ph.offset, slot(ph.offset, ph.len)?)?);
        }
        let mut sizes: Vec<(u64, usize)> = parts.iter().map(|p| (p.offset, p.len())).collect();
        sizes.push((sh.offset, sec.payload.len + extra));
        let total = region::layout(&sizes)?;
        let work = parts
            .iter()
            .map(|p| p.payload.work())
            .chain([sec.payload.work()])
            .max()
            .unwrap_or(0);
        let Bufs {
            page,
            scratch: s,
            work,
            mut zstd,
        } = out.page(total, work)?;
        let mut at = region::write_head(page, &sizes);
        let sec_len = sec.payload.len;
        parts.push(sec);
        for p in &parts {
            let plain = &s[p.slot.start..p.slot.start + p.plain];
            let to = &mut page[at..at + p.len()];
            let len = p.payload.len;
            p.payload
                .write_to(plain, &mut to[..len], work, zstd.as_mut())?;
            p.kind.fill(to, len)?;
            at += p.len();
        }
        section::write_table(&mut page[at - sec_len..], sec_len, lo, hi)
    }
}
