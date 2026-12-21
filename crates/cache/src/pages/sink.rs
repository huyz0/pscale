//! [`PageSink`]: where a decode hook writes a block's plaintext, its scratch and its
//! workspace, all in managed pages.

use super::kept::Kept;
use super::{KeptKind, KeptWork, Page, Pages, Ticket};
use bytes::Bytes;
use pscale_blob::BlobError;

/// Where a decoder writes a block's plaintext: pages it asks for here, never the heap.
pub struct PageSink<'a> {
    pages: &'a Pages,
    ticket: &'a Ticket,
    out: Option<Page>,
    scratch: Option<Page>,
    work: Option<Page>,
    kept: Option<Kept>,
    offset: u64,
}

impl<'a> PageSink<'a> {
    pub(crate) fn new(pages: &'a Pages, ticket: &'a Ticket) -> Self {
        Self {
            pages,
            ticket,
            out: None,
            scratch: None,
            work: None,
            kept: None,
            offset: 0,
        }
    }

    /// The sink for the block at `offset` of its object.
    pub(crate) fn at(mut self, offset: u64) -> Self {
        self.offset = offset;
        self
    }

    /// Where the block starts in its object (a decoder may bind it into an AEAD's AAD).
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// `len` zero bytes of managed scratch space alone, for a decoder that learns the block's
    /// decoded length only from an intermediate plaintext (a decrypted block). Zeroed when
    /// the decode ends; asking again replaces it.
    pub fn scratch(&mut self, len: usize) -> Result<&mut [u8], BlobError> {
        self.scratch = None;
        let s = self.scratch.insert(self.pages.alloc(self.ticket, len)?);
        Ok(s.fill())
    }

    /// `len` zero bytes for the block, beside the scratch [`PageSink::scratch`] gave, as it
    /// was left (empty if none was asked for). Asking again replaces the block's bytes only.
    pub fn alloc_keeping_scratch(
        &mut self,
        len: usize,
    ) -> Result<(&mut [u8], &mut [u8]), BlobError> {
        self.out = None;
        let out = self.out.insert(self.pages.alloc(self.ticket, len)?);
        let s = match &mut self.scratch {
            Some(s) => s.fill(),
            None => &mut [],
        };
        Ok((out.fill(), s))
    }

    /// [`PageSink::alloc_keeping_scratch`], plus `work` zero bytes of managed workspace (a
    /// decoder's own state, such as zstd's decoding context, which holds plaintext literals),
    /// zeroed when the decode ends; none is taken for 0. Asking again replaces the block's
    /// bytes and the workspace.
    #[allow(clippy::type_complexity)]
    pub fn alloc_with_work(
        &mut self,
        len: usize,
        work: usize,
    ) -> Result<(&mut [u8], &mut [u8], &mut [u8]), BlobError> {
        self.out = None;
        self.work = None;
        let out = self.out.insert(self.pages.alloc(self.ticket, len)?);
        let w: &mut [u8] = match work {
            0 => &mut [],
            n => self.work.insert(self.pages.alloc(self.ticket, n)?).fill(),
        };
        let s: &mut [u8] = match &mut self.scratch {
            Some(s) => s.fill(),
            None => &mut [],
        };
        Ok((out.fill(), s, w))
    }

    /// [`PageSink::alloc_keeping_scratch`], plus `work` bytes of managed workspace for a
    /// decoder of `kind` that keeps its state across decodes (zstd's decoding context): one a
    /// decoder of `kind` set up and left, at the same address, or zeroed pages. It goes back to
    /// the node's pool when the decode ends, if the decoder set `ready`, and is zeroed when a
    /// revocation of the database it last decoded for drops it. Asking again in one decode
    /// replaces the block's bytes and keeps the workspace.
    #[allow(clippy::type_complexity)]
    pub fn alloc_with_kept(
        &mut self,
        len: usize,
        kind: &'static KeptKind,
        work: usize,
    ) -> Result<(&mut [u8], &mut [u8], KeptWork<'_>), BlobError> {
        self.out = None;
        if let Some(k) = self.kept.take_if(|k| !k.fits(kind, work)) {
            self.pages.give_back(self.ticket, k);
        }
        if self.kept.is_none() {
            self.kept = Some(self.pages.take_kept(self.ticket, kind, work)?);
        }
        let out = self.out.insert(self.pages.alloc(self.ticket, len)?);
        let s: &mut [u8] = match &mut self.scratch {
            Some(s) => s.fill(),
            None => &mut [],
        };
        let k = self.kept.as_mut().expect("taken above");
        Ok((
            out.fill(),
            s,
            KeptWork {
                buf: k.page.fill(),
                ready: &mut k.ready,
            },
        ))
    }

    /// `len` zero bytes in managed pages for the decoded block. Asking again replaces (and
    /// zeroes) what was given before.
    pub fn alloc(&mut self, len: usize) -> Result<&mut [u8], BlobError> {
        self.out = None;
        let page = self.out.insert(self.pages.alloc(self.ticket, len)?);
        Ok(page.fill())
    }

    /// `len` bytes for the block and `scratch` bytes of managed scratch space (an intermediate
    /// plaintext, such as a decrypted block before decompression), zeroed when the decode ends.
    pub fn alloc_with_scratch(
        &mut self,
        len: usize,
        scratch: usize,
    ) -> Result<(&mut [u8], &mut [u8]), BlobError> {
        self.out = None;
        self.scratch = None;
        let out = self.pages.alloc(self.ticket, len)?;
        let s = self.pages.alloc(self.ticket, scratch)?;
        let out = self.out.insert(out);
        let s = self.scratch.insert(s);
        Ok((out.fill(), s.fill()))
    }

    /// The decoded block, as `Bytes` owned by its pages; empty if the decoder asked for none.
    pub(crate) fn finish(mut self) -> Result<Bytes, BlobError> {
        let page = match self.out.take() {
            Some(p) => p,
            None => self.pages.alloc(self.ticket, 0)?,
        };
        Ok(Bytes::from_owner(page))
    }
}

impl Drop for PageSink<'_> {
    fn drop(&mut self) {
        if let Some(k) = self.kept.take() {
            self.pages.give_back(self.ticket, k);
        }
    }
}
