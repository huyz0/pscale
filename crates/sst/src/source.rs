//! The decoded-section boundary (decision OQ-48): the reader asks for sections by handle and gets
//! their plaintext back. `pscale-cache` implements [`Sections`] with its managed pages, calling
//! the decode hook once per miss, so a hit pays neither the tag nor the codec. Here,
//! [`Uncached`] decodes on every call (tests, tools, RustFS checks) and [`Memo`] keeps decoded
//! sections in memory as a stand-in for the cache's pages in benchmarks.

use crate::error::{Error, Result};
use crate::index::Handle;
use crate::read::RangeRead;
use crate::scan::{DEFAULT_GAP, coalesce};
use bytes::Bytes;
use std::collections::BTreeMap;
use std::future::Future;
use std::ops::Range;
use std::sync::Mutex;

/// Where a decode hook writes a section's plaintext: a cache's managed pages (locked, zeroed when
/// freed, revocable), or the heap for [`Uncached`]. A decode first opens the stored bytes in
/// scratch, which tells it the decoded length, then asks for the page.
pub trait Out {
    /// `len` bytes of scratch, kept until the decode ends; asking again replaces it.
    fn scratch(&mut self, len: usize) -> Result<&mut [u8]>;

    /// Scratch holding a copy of `src`.
    fn scratch_from(&mut self, src: &[u8]) -> Result<&mut [u8]> {
        let s = self.scratch(src.len())?;
        s.copy_from_slice(src);
        Ok(s)
    }

    /// `len` bytes for the decoded section, beside the scratch as it was left (empty if none)
    /// and `work` bytes of workspace, zeroed when the decode ends (zstd's decoding context,
    /// [`crate::static_zstd`]; 0 when the section needs none). Asking again replaces the page and the
    /// workspace.
    fn page(&mut self, len: usize, work: usize) -> Result<Bufs<'_>>;
}

/// What [`Out::page`] hands a decode: the page, the scratch as it was left, and a workspace.
/// Its `Debug` shows lengths only: all three can hold plaintext.
pub struct Bufs<'a> {
    /// The decoded section's bytes.
    pub page: &'a mut [u8],
    /// The scratch, as the decode left it.
    pub scratch: &'a mut [u8],
    /// The workspace asked for; empty when `zstd` is given instead.
    pub work: &'a mut [u8],
    /// A zstd decoder the `Out` keeps across decodes, in place of a workspace: see
    /// [`crate::static_zstd::Decoder`].
    pub zstd: Option<crate::static_zstd::Decoder<'a>>,
}

impl std::fmt::Debug for Bufs<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bufs")
            .field("page", &self.page.len())
            .field("scratch", &self.scratch.len())
            .field("work", &self.work.len())
            .field("zstd", &self.zstd.is_some())
            .finish()
    }
}

/// Turns a section's stored bytes into its page, in an [`Out`]: CRC, keyring, AEAD open, codec.
pub type Decode<'a> = dyn Fn(Handle, &[u8], &mut dyn Out) -> Result<()> + Sync + 'a;

/// An [`Out`] on the heap, for tools, tests and [`Uncached`]. Not the BYOK path: nothing it held
/// is zeroed; plaintext that must not outlive its use goes through a cache's managed pages.
#[derive(Debug, Default)]
pub struct HeapOut {
    page: Vec<u8>,
    scratch: Vec<u8>,
    zstd: Option<crate::static_zstd::HeapDecoder>,
}

impl HeapOut {
    /// Runs `decode` on the stored bytes `env` of the section at `h`; returns its page.
    pub fn decode(decode: &Decode<'_>, h: Handle, env: &[u8]) -> Result<Vec<u8>> {
        HeapOut::default().run(decode, h, env)
    }

    /// [`HeapOut::decode`] on this `Out`, so its scratch and zstd decoder serve the next
    /// section too.
    pub fn run(&mut self, decode: &Decode<'_>, h: Handle, env: &[u8]) -> Result<Vec<u8>> {
        decode(h, env, self)?;
        Ok(std::mem::take(&mut self.page))
    }
}

impl Out for HeapOut {
    fn scratch(&mut self, len: usize) -> Result<&mut [u8]> {
        self.scratch.clear();
        self.scratch.resize(len, 0);
        Ok(&mut self.scratch)
    }

    fn scratch_from(&mut self, src: &[u8]) -> Result<&mut [u8]> {
        self.scratch.clear();
        self.scratch.extend_from_slice(src);
        Ok(&mut self.scratch)
    }

    fn page(&mut self, len: usize, work: usize) -> Result<Bufs<'_>> {
        self.page = vec![0; len];
        if work > 0 && self.zstd.is_none() {
            self.zstd = Some(crate::static_zstd::HeapDecoder::new()?);
        }
        Ok(Bufs {
            page: &mut self.page,
            scratch: &mut self.scratch,
            work: &mut [],
            zstd: match work {
                0 => None,
                _ => self.zstd.as_mut().map(|d| d.decoder()),
            },
        })
    }
}

/// Decoded sections of one object.
pub trait Sections: Sync {
    /// A decoded section; a cache's page guard, which the reader drops before it yields.
    type Page: AsRef<[u8]> + Clone + Send + Sync;

    /// The object's last `len` bytes, raw (to open the SST from its footer).
    fn read_suffix(&self, len: u32) -> impl Future<Output = Result<Bytes>> + Send;

    /// The sections at `handles`, all of database `db_id`, in one round: misses are read (a
    /// cache coalesces adjacent ones) and decoded with `decode`, which a cache runs once per
    /// miss and never caches a failure of.
    fn pages(
        &self,
        db_id: u64,
        handles: &[Handle],
        decode: &Decode<'_>,
    ) -> impl Future<Output = Result<Vec<Self::Page>>> + Send;

    /// The one section at `h`: [`Sections::pages`] without the page list, for a point read's
    /// dependent reads.
    fn page(
        &self,
        db_id: u64,
        h: Handle,
        decode: &Decode<'_>,
    ) -> impl Future<Output = Result<Self::Page>> + Send {
        async move {
            self.pages(db_id, &[h], decode)
                .await?
                .pop()
                .ok_or(Error::Corrupt("no page"))
        }
    }

    /// The one section at `h`, if it is at hand: what [`Sections::page`] would answer without
    /// waiting, asked before a decode hook is made ready for a miss.
    #[inline]
    fn hit(&self, _h: Handle) -> Option<Self::Page> {
        None
    }

    /// The bytes `at` of a page: a copy, unless the page can be kept for them.
    fn part(page: Self::Page, at: Range<usize>) -> Bytes {
        Bytes::copy_from_slice(&page.as_ref()[at])
    }

    /// The section at `h`, whose stored bytes the caller already holds (from the manifest).
    fn seeded(
        &self,
        db_id: u64,
        h: Handle,
        sealed: &[u8],
        decode: &Decode<'_>,
    ) -> Result<Self::Page>;
}

/// Decodes every section on every call, over a raw [`RangeRead`]. One call is one round: its
/// handles are coalesced with the default gap and read with one `read_ranges`.
#[derive(Debug)]
pub struct Uncached<R>(pub R);

fn read_err<E: std::error::Error + Send + Sync + 'static>(e: E) -> Error {
    Error::Read(Box::new(e))
}

impl<R: RangeRead> Sections for Uncached<R> {
    type Page = Bytes;

    async fn read_suffix(&self, len: u32) -> Result<Bytes> {
        self.0.read_suffix(len).await.map_err(read_err)
    }

    async fn pages(&self, _db: u64, handles: &[Handle], decode: &Decode<'_>) -> Result<Vec<Bytes>> {
        let mut sorted: Vec<(u64, u32, usize)> = handles
            .iter()
            .enumerate()
            .map(|(i, h)| (h.offset, h.len, i))
            .collect();
        sorted.sort_unstable();
        let reads = coalesce(
            &sorted
                .iter()
                .map(|&(o, l, _)| (o, l, crate::scan::Action::Read))
                .collect::<Vec<_>>(),
            DEFAULT_GAP,
        );
        let got = self
            .0
            .read_ranges(&reads.iter().map(|r| (r.offset, r.len)).collect::<Vec<_>>())
            .await
            .map_err(read_err)?;
        let mut out: Vec<Option<Bytes>> = vec![None; handles.len()];
        // One `Out` for the round: its zstd decoder is set up once, not once per block.
        let mut heap = HeapOut::default();
        let mut k = 0;
        for (r, b) in reads.iter().zip(got) {
            if b.len() != r.len as usize {
                return Err(Error::Corrupt("short range read"));
            }
            for &(off, len, _) in &r.blocks {
                let (_, _, i) = sorted[k];
                k += 1;
                let env = &b[off as usize..(off + len) as usize];
                out[i] = Some(Bytes::from(heap.run(decode, handles[i], env)?));
            }
        }
        Ok(out
            .into_iter()
            .map(|p| p.expect("every handle read"))
            .collect())
    }

    fn seeded(&self, _db: u64, h: Handle, sealed: &[u8], decode: &Decode<'_>) -> Result<Bytes> {
        Ok(Bytes::from(HeapOut::decode(decode, h, sealed)?))
    }
}

/// Keeps every decoded section in memory, keyed by offset, as a cache's managed pages would:
/// a hit runs no decode. For benchmarks and tests of the hit path.
#[derive(Debug)]
pub struct Memo<S> {
    inner: S,
    pages: Mutex<BTreeMap<u64, Bytes>>,
}

impl<S> Memo<S> {
    /// An empty memo over `inner`.
    pub fn new(inner: S) -> Self {
        Memo {
            inner,
            pages: Mutex::new(BTreeMap::new()),
        }
    }

    /// Drops every page of the object (as a revoke would for one database).
    pub fn clear(&self) {
        self.lock().clear();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<u64, Bytes>> {
        self.pages.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl<S: Sections<Page = Bytes>> Sections for Memo<S> {
    type Page = Bytes;

    async fn read_suffix(&self, len: u32) -> Result<Bytes> {
        self.inner.read_suffix(len).await
    }

    fn hit(&self, h: Handle) -> Option<Bytes> {
        self.lock().get(&h.offset).cloned()
    }

    async fn pages(&self, db: u64, handles: &[Handle], decode: &Decode<'_>) -> Result<Vec<Bytes>> {
        {
            // All hits: one pass, one allocation (the page list).
            let p = self.lock();
            let hits: Option<Vec<Bytes>> =
                handles.iter().map(|h| p.get(&h.offset).cloned()).collect();
            if let Some(hits) = hits {
                return Ok(hits);
            }
        }
        let missing: Vec<Handle> = {
            let p = self.lock();
            handles
                .iter()
                .filter(|h| !p.contains_key(&h.offset))
                .copied()
                .collect()
        };
        let got = self.inner.pages(db, &missing, decode).await?;
        let mut p = self.lock();
        for (h, b) in missing.iter().zip(&got) {
            p.insert(h.offset, b.clone());
        }
        Ok(handles
            .iter()
            .map(|h| p.get(&h.offset).cloned().expect("inserted"))
            .collect())
    }

    async fn page(&self, db: u64, h: Handle, decode: &Decode<'_>) -> Result<Bytes> {
        if let Some(b) = self.lock().get(&h.offset) {
            return Ok(b.clone());
        }
        let b = self
            .inner
            .pages(db, &[h], decode)
            .await?
            .pop()
            .ok_or(Error::Corrupt("no page"))?;
        self.lock().insert(h.offset, b.clone());
        Ok(b)
    }

    fn seeded(&self, db: u64, h: Handle, sealed: &[u8], decode: &Decode<'_>) -> Result<Bytes> {
        if let Some(b) = self.lock().get(&h.offset) {
            return Ok(b.clone());
        }
        let b = self.inner.seeded(db, h, sealed, decode)?;
        self.lock().insert(h.offset, b.clone());
        Ok(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::read::{Counting, MemObject};

    fn h(offset: u64, len: u32) -> Handle {
        Handle { offset, len }
    }

    /// Decoding is the identity with a marker, so a test sees which bytes were decoded.
    fn mark(_: Handle, env: &[u8], out: &mut dyn Out) -> Result<()> {
        let s = out.scratch(env.len())?;
        s.copy_from_slice(env);
        let Bufs {
            page, scratch: s, ..
        } = out.page(env.len() + 1, 0)?;
        page[..s.len()].copy_from_slice(s);
        page[s.len()] = b'!';
        Ok(())
    }

    fn object() -> Counting<MemObject> {
        Counting::new(MemObject(Bytes::from_static(b"0123456789abcdefghij")))
    }

    #[test]
    fn uncached_reads_one_round_in_the_callers_order() {
        let src = Uncached(object());
        let got = pollster::block_on(src.pages(1, &[h(10, 2), h(0, 3)], &mark)).unwrap();
        assert_eq!(
            got,
            vec![Bytes::from_static(b"ab!"), Bytes::from_static(b"012!")]
        );
        assert_eq!(src.0.counts().rounds, 1);
        let one = pollster::block_on(src.page(1, h(4, 2), &mark)).unwrap();
        assert_eq!(one, Bytes::from_static(b"45!"));
        assert_eq!(
            src.seeded(1, h(0, 1), b"zz", &mark).unwrap(),
            Bytes::from_static(b"zz!")
        );
        assert_eq!(&pollster::block_on(src.read_suffix(3)).unwrap()[..], b"hij");
        assert!(pollster::block_on(src.pages(1, &[h(18, 9)], &mark)).is_err());
        let fail = |_: Handle, _: &[u8], _: &mut dyn Out| -> Result<()> { Err(Error::Revoked(1)) };
        assert!(matches!(
            pollster::block_on(src.pages(1, &[h(0, 1)], &fail)),
            Err(Error::Revoked(1))
        ));
    }

    #[test]
    fn memo_decodes_each_section_once_and_never_keeps_a_failure() {
        let memo = Memo::new(Uncached(object()));
        let fail = |_: Handle, _: &[u8], _: &mut dyn Out| -> Result<()> { Err(Error::Revoked(1)) };
        assert!(pollster::block_on(memo.page(1, h(0, 2), &fail)).is_err());
        assert!(pollster::block_on(memo.pages(1, &[h(0, 2)], &fail)).is_err());
        assert!(memo.seeded(1, h(0, 2), b"x", &fail).is_err());
        let got = pollster::block_on(memo.pages(1, &[h(0, 2), h(5, 1)], &mark)).unwrap();
        assert_eq!(
            got,
            vec![Bytes::from_static(b"01!"), Bytes::from_static(b"5!")]
        );
        let reads = memo.inner.0.counts().ranges;
        // Hits read nothing and never decode again.
        let hit = pollster::block_on(memo.pages(1, &[h(5, 1), h(0, 2)], &fail)).unwrap();
        assert_eq!(hit[0], Bytes::from_static(b"5!"));
        assert_eq!(
            pollster::block_on(memo.page(1, h(0, 2), &fail)).unwrap(),
            hit[1]
        );
        assert_eq!(memo.seeded(1, h(5, 1), b"q", &fail).unwrap(), hit[0]);
        // A mix reads only the miss.
        let mixed = pollster::block_on(memo.pages(1, &[h(0, 2), h(8, 2)], &mark)).unwrap();
        assert_eq!(mixed[1], Bytes::from_static(b"89!"));
        assert_eq!(memo.inner.0.counts().ranges, reads + 1);
        assert_eq!(
            memo.seeded(1, h(30, 2), b"qq", &mark).unwrap(),
            Bytes::from_static(b"qq!")
        );
        assert_eq!(
            pollster::block_on(memo.page(1, h(12, 1), &mark)).unwrap(),
            Bytes::from_static(b"c!")
        );
        memo.clear();
        assert!(
            pollster::block_on(memo.page(1, h(0, 2), &fail)).is_err(),
            "cleared"
        );
        assert_eq!(&pollster::block_on(memo.read_suffix(2)).unwrap()[..], b"ij");
    }

    #[test]
    fn heap_out_keeps_the_scratch_beside_the_page_and_replaces_it_when_asked() {
        let mut out = HeapOut::default();
        let b = out.page(2, 0).unwrap();
        assert_eq!(
            (b.page.len(), b.scratch.len(), b.work.len()),
            (2, 0, 0),
            "no scratch yet"
        );
        assert!(
            b.zstd.is_none(),
            "no decoder unless a workspace is asked for"
        );
        out.scratch(3).unwrap().copy_from_slice(b"abc");
        out.scratch(2).unwrap().copy_from_slice(b"xy");
        let b = out.page(2, 5).unwrap();
        // A workspace asked for is the kept zstd decoder, not bytes.
        assert_eq!(
            (&*b.scratch, b.work.len(), b.zstd.is_some()),
            (&b"xy"[..], 0, true)
        );
        b.page.copy_from_slice(b.scratch);
        assert_eq!(out.page, b"xy");
    }
}
