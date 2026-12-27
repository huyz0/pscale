//! A section's position table: the walk that validates a section's plaintext and finds where each
//! index partition, filter partition and tombstone entry starts, and the table and trailer it
//! writes after the plaintext to make the section's page.

use super::TRAILER;
use crate::codec::Cursor;
use crate::entry::MAX_KEY;
use crate::error::{Error, Result};
use crate::index::Handle;
use crate::meta::MAX_TOMBSTONES;

/// The counts a section's walk finds.
struct Counts {
    entries: u64,
    nidx: usize,
    nfil: usize,
    ntomb: usize,
}

/// Walks a section's plaintext, checking every partition handle lies in `[lo, hi)` and the
/// section ends where its last entry does. `on` sees each entry's start and, for a partition,
/// its handle and whether it is a filter.
fn walk(
    plain: &[u8],
    lo: u64,
    hi: u64,
    on: &mut dyn FnMut(u32, Option<(Handle, bool)>),
) -> Result<Counts> {
    let len = plain.len();
    u32::try_from(len).map_err(|_| Error::TooLarge("section"))?;
    let mut c = Cursor::new(plain);
    let entries = c.varint()?;
    c.u64()?;
    c.bytes(MAX_KEY)?;
    c.bytes(MAX_KEY)?;
    let nidx = c.len(len / 21)?;
    for _ in 0..nidx {
        let at = c.pos() as u32;
        c.bytes(MAX_KEY)?;
        c.u64()?;
        let h = Handle::decode(&mut c)?.within(lo, hi)?;
        on(at, Some((h, false)));
    }
    let nfil = c.len(len / 14)?;
    for _ in 0..nfil {
        let at = c.pos() as u32;
        c.bytes(MAX_KEY)?;
        c.bytes(MAX_KEY)?;
        let h = Handle::decode(&mut c)?.within(lo, hi)?;
        on(at, Some((h, true)));
    }
    let ntomb = c.len(MAX_TOMBSTONES)?;
    for _ in 0..ntomb {
        on(c.pos() as u32, None);
        c.bytes(MAX_KEY)?;
        c.bytes(MAX_KEY)?;
        c.u64()?;
    }
    c.u64()?;
    if !c.is_empty() {
        return Err(Error::Corrupt("database section length"));
    }
    Ok(Counts {
        entries,
        nidx,
        nfil,
        ntomb,
    })
}

/// Validates a section's plaintext (every partition handle in `[lo, hi)`) and returns the bytes
/// its position table and trailer add to make its page.
pub fn table_len(plain: &[u8], lo: u64, hi: u64) -> Result<usize> {
    let c = walk(plain, lo, hi, &mut |_, _| {})?;
    Ok((c.nidx + c.nfil + c.ntomb) * 4 + TRAILER)
}

/// The section's partitions, `(handle, is_filter)`, each checked to lie in `[lo, hi)`.
pub fn partitions(plain: &[u8], lo: u64, hi: u64, on: &mut dyn FnMut(Handle, bool)) -> Result<()> {
    walk(plain, lo, hi, &mut |_, p| {
        if let Some((h, f)) = p {
            on(h, f);
        }
    })
    .map(|_| ())
}

/// Turns `page`, whose first `plain_len` bytes are a section's plaintext and whose rest is
/// [`table_len`] bytes, into its section page by writing the position table and trailer.
pub fn write_table(page: &mut [u8], plain_len: usize, lo: u64, hi: u64) -> Result<()> {
    let (plain, table) = page
        .split_at_mut_checked(plain_len)
        .ok_or(Error::Corrupt("section page"))?;
    let mut at = 0usize;
    let mut room = true;
    let c = walk(plain, lo, hi, &mut |p, _| match table.get_mut(at..at + 4) {
        Some(t) => {
            t.copy_from_slice(&p.to_le_bytes());
            at += 4;
        }
        None => room = false,
    })?;
    if !room || table.len() != at + TRAILER {
        return Err(Error::Corrupt("section page table length"));
    }
    let t = &mut table[at..];
    t[..8].copy_from_slice(&c.entries.to_le_bytes());
    for (i, n) in [plain_len, c.nidx, c.nfil, c.ntomb].into_iter().enumerate() {
        t[8 + 4 * i..12 + 4 * i].copy_from_slice(&(n as u32).to_le_bytes());
    }
    Ok(())
}

/// Validates a section's plaintext (every partition handle in `[lo, hi)`) and appends its
/// position table, in place.
pub fn page(mut plain: Vec<u8>, lo: u64, hi: u64) -> Result<Vec<u8>> {
    let len = plain.len();
    let extra = table_len(&plain, lo, hi)?;
    plain.resize(len + extra, 0);
    write_table(&mut plain, len, lo, hi)?;
    Ok(plain)
}
