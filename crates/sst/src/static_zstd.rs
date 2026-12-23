//! zstd decoding on a context placed in caller-owned memory (decision OQ-54, closing OQ-48's
//! gap): `ZSTD_initStaticDCtx` lays the decoder's state, its literal buffer included, over a
//! workspace the caller hands in, so a section's plaintext never touches the heap. On the read
//! path that workspace is a managed page of `pscale-cache`, zeroed when the decode ends.
//!
//! A static context never allocates: zstd refuses, rather than allocates, anything that would
//! not fit (a dictionary, a streaming window), and a one-shot frame decode needs neither.

use crate::error::{Error, Result};
use pscale_cache::{KeptKind, PageSink};
use std::ffi::c_void;
use std::sync::OnceLock;

/// The workspace's alignment, which `ZSTD_initStaticDCtx` requires.
const ALIGN: usize = 8;

/// Bytes of workspace [`decompress`] needs: zstd's own estimate of a decoding context, plus
/// room to align it (96,000 + 8 at zstd 1.6.0).
pub fn workspace_len() -> usize {
    static LEN: OnceLock<usize> = OnceLock::new();
    *LEN.get_or_init(|| estimate() + ALIGN)
}

#[allow(unsafe_code)]
fn estimate() -> usize {
    // SAFETY: a pure function of the library's compile-time constants; takes no pointer.
    unsafe { zstd_sys::ZSTD_estimateDCtxSize() }
}

/// Decompresses the zstd frame `src` into `dst`, which it must fill exactly, with the decoding
/// context laid over `work` (at least [`workspace_len`] bytes, refused if shorter). Allocates
/// nothing. `work` holds decoded literals afterwards: the caller zeroes or drops it as it
/// would the plaintext.
pub fn decompress(src: &[u8], dst: &mut [u8], work: &mut [u8]) -> Result<()> {
    if work.len() < workspace_len() {
        return Err(Error::Internal(
            "zstd workspace shorter than a decoding context",
        ));
    }
    let skip = work.as_ptr().align_offset(ALIGN);
    let work = &mut work[skip..];
    debug_assert!(work.len() >= estimate() && work.as_ptr().addr().is_multiple_of(ALIGN));
    let got = decode(src, dst, work)?;
    if got != dst.len() {
        return Err(Error::Corrupt("decompressed length differs"));
    }
    Ok(())
}

/// A decoding context laid over a workspace once and used for many frames.
/// `ZSTD_initStaticDCtx` probes the CPU (a `CPUID`, which traps to the hypervisor on a VM) and
/// sets the context up on every call: 18.4 µs of a 32 KiB block's decode against 3.8 µs on a
/// kept context. The workspace is either [`HeapDecoder`]'s (not the BYOK path) or a managed page
/// `pscale-cache` keeps between misses (on the reader's cache path).
pub struct Decoder<'w> {
    /// Aligned; the context starts at its first byte.
    work: &'w mut [u8],
}

impl std::fmt::Debug for Decoder<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Decoder")
            .field("len", &self.work.len())
            .finish()
    }
}

impl<'w> Decoder<'w> {
    /// Lays a fresh context over `work` (at least [`workspace_len`] bytes, refused if shorter).
    pub fn init(work: &'w mut [u8]) -> Result<Self> {
        if work.len() < workspace_len() {
            return Err(Error::Internal(
                "zstd workspace shorter than a decoding context",
            ));
        }
        let skip = work.as_ptr().align_offset(ALIGN);
        let work = &mut work[skip..];
        init(work)?;
        Ok(Decoder { work })
    }

    /// The decoder [`Decoder::init`] laid over `work` before.
    ///
    /// # Safety
    ///
    /// `work` must be the buffer an earlier [`Decoder::init`] succeeded on, at the same address,
    /// and nothing but decoders over it may have written it since.
    #[allow(unsafe_code)]
    unsafe fn resume(work: &'w mut [u8]) -> Self {
        let skip = work.as_ptr().align_offset(ALIGN);
        Decoder {
            work: &mut work[skip..],
        }
    }

    /// Decompresses the zstd frame `src` into `dst`, which it must fill exactly, on the kept
    /// context. Allocates nothing.
    #[allow(unsafe_code)]
    pub fn decompress(&mut self, src: &[u8], dst: &mut [u8]) -> Result<()> {
        // SAFETY: `init` laid the context at `work`'s start, or `resume`'s caller vouched that
        // it did; `work` is borrowed exclusively for 'w, so nothing else writes it meanwhile.
        let got = unsafe { run(self.work, src, dst) }?;
        if got != dst.len() {
            return Err(Error::Corrupt("decompressed length differs"));
        }
        Ok(())
    }
}

/// The kind of `pscale-cache`'s kept workspaces that hold a context of this module. Private, so
/// a workspace the cache hands back as set up was set up by [`kept_page`] and nothing else.
static KIND: KeptKind = KeptKind::new();

/// [`PageSink::alloc_with_kept`] for a zstd section: `len` bytes for its page, the scratch, and
/// a decoder over a managed workspace the cache keeps between misses, set up once.
pub(crate) fn kept_page<'s>(
    sink: &'s mut PageSink<'_>,
    len: usize,
) -> Result<(&'s mut [u8], &'s mut [u8], Decoder<'s>)> {
    let (page, scratch, k) = sink
        .alloc_with_kept(len, &KIND, workspace_len())
        .map_err(|e| Error::Read(Box::new(e)))?;
    let d = if *k.ready {
        // SAFETY: the cache hands a workspace back as `ready` only to a holder of `KIND`, at
        // the address it had (managed pages never move), and only this function holds `KIND`:
        // it set `ready` below once `init` succeeded, and handed the workspace on only inside
        // a `Decoder`, whose buffer is private and written by zstd alone.
        #[allow(unsafe_code)]
        unsafe {
            Decoder::resume(k.buf)
        }
    } else {
        let d = Decoder::init(k.buf)?;
        *k.ready = true;
        d
    };
    Ok((page, scratch, d))
}

/// A [`Decoder`] over a heap workspace of its own, wiped on drop: for [`crate::HeapOut`], which
/// is not the BYOK path.
pub struct HeapDecoder {
    buf: Vec<u8>,
}

impl std::fmt::Debug for HeapDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeapDecoder")
            .field("len", &self.buf.len())
            .finish()
    }
}

impl HeapDecoder {
    /// A decoder over a fresh workspace of [`workspace_len`] bytes.
    pub fn new() -> Result<Self> {
        let mut buf = vec![0u8; workspace_len()];
        Decoder::init(&mut buf)?;
        Ok(HeapDecoder { buf })
    }

    /// The decoder, set up once in [`HeapDecoder::new`].
    #[allow(unsafe_code)]
    pub fn decoder(&mut self) -> Decoder<'_> {
        // SAFETY: `new` ran `Decoder::init` on `buf`, which is private and never resized, so
        // its address is unchanged and only decoders over it have written it.
        unsafe { Decoder::resume(&mut self.buf) }
    }

    /// [`Decoder::decompress`] on this workspace.
    pub fn decompress(&mut self, src: &[u8], dst: &mut [u8]) -> Result<()> {
        self.decoder().decompress(src, dst)
    }
}

impl Drop for HeapDecoder {
    fn drop(&mut self) {
        self.buf.fill(0);
        std::hint::black_box(&mut self.buf);
    }
}

#[cfg(test)]
thread_local! {
    /// Contexts this thread set up, for tests.
    static INITS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Lays a decoding context over `work` (aligned, at least `estimate()` bytes).
#[allow(unsafe_code)]
fn init(work: &mut [u8]) -> Result<()> {
    #[cfg(test)]
    INITS.with(|n| n.set(n.get() + 1));
    // SAFETY: `work` is a live, exclusively borrowed, 8-byte aligned buffer of at least
    // `ZSTD_estimateDCtxSize()` bytes; the context zstd lays there lives only in `work`.
    let dctx =
        unsafe { zstd_sys::ZSTD_initStaticDCtx(work.as_mut_ptr().cast::<c_void>(), work.len()) };
    if dctx.is_null() || dctx.cast::<u8>() != work.as_mut_ptr() {
        return Err(Error::Internal("zstd workspace refused"));
    }
    Ok(())
}

/// Decodes `src` into `dst` on the context `init` laid at the start of `work`.
///
/// # Safety
///
/// `work` must start with a context [`init`] laid there, at this address, and nothing but zstd
/// may have written `work` since.
#[allow(unsafe_code)]
unsafe fn run(work: &mut [u8], src: &[u8], dst: &mut [u8]) -> Result<usize> {
    // SAFETY: by the caller's contract `work` starts with a live context (`init` checked that
    // `ZSTD_initStaticDCtx` returned the workspace's start). `dst` and `src` are valid for their
    // lengths and do not overlap `work` (three distinct borrows); zstd writes at most
    // `dst.len()` bytes.
    let n = unsafe {
        zstd_sys::ZSTD_decompressDCtx(
            work.as_mut_ptr().cast::<zstd_sys::ZSTD_DCtx>(),
            dst.as_mut_ptr().cast::<c_void>(),
            dst.len(),
            src.as_ptr().cast::<c_void>(),
            src.len(),
        )
    };
    // SAFETY: a pure function of the returned code.
    if unsafe { zstd_sys::ZSTD_isError(n) } != 0 {
        return Err(Error::Corrupt("zstd"));
    }
    Ok(n)
}

/// The FFI calls, over an aligned workspace of at least `estimate()` bytes.
#[allow(unsafe_code)]
fn decode(src: &[u8], dst: &mut [u8], work: &mut [u8]) -> Result<usize> {
    init(work)?;
    // SAFETY: `init` just laid the context at `work`'s start.
    unsafe { run(work, src, dst) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn frame(payload: &[u8]) -> Vec<u8> {
        zstd::bulk::compress(payload, 3).unwrap()
    }

    #[test]
    fn the_workspace_is_zstds_estimate_plus_alignment() {
        assert_eq!(workspace_len(), estimate() + ALIGN);
        assert!(estimate() > 64 * 1024, "the literal buffer alone is 64 KiB");
    }

    #[test]
    fn a_short_workspace_is_refused_and_any_offset_works() {
        let payload: Vec<u8> = (0..40_000u32).map(|i| (i % 251) as u8).collect();
        let f = frame(&payload);
        let mut dst = vec![0u8; payload.len()];
        let mut work = vec![0u8; workspace_len() + 7];
        assert!(decompress(&f, &mut dst, &mut work[..workspace_len() - 1]).is_err());
        for off in 0..8 {
            dst.fill(0);
            decompress(&f, &mut dst, &mut work[off..off + workspace_len()]).unwrap();
            assert_eq!(dst, payload);
        }
    }

    #[test]
    fn wrong_lengths_and_garbage_are_errors() {
        let payload = vec![7u8; 5000];
        let f = frame(&payload);
        let mut work = vec![0u8; workspace_len()];
        assert!(decompress(&f, &mut vec![0; 4999], &mut work).is_err());
        assert!(decompress(&f, &mut vec![0; 5001], &mut work).is_err());
        assert!(decompress(&f[..f.len() - 1], &mut vec![0; 5000], &mut work).is_err());
        assert!(decompress(b"not a frame", &mut vec![0; 5000], &mut work).is_err());
    }

    /// Misses through `pscale-cache` set a context up once and resume it after; a miss for
    /// another database sets it up again on the zeroed workspace.
    #[test]
    fn cache_misses_set_the_context_up_once_per_database() {
        use bytes::Bytes;
        use pscale_blob::{Blob, BlobError, BlobSettings, MemStore, ObjectKey, VirtualTime};
        use pscale_cache::{Cache, CacheClass, CacheSettings, PageLock, PageSettings};
        let payload: Vec<u8> = (0..40_000u32).map(|i| (i % 251) as u8).collect();
        let f = frame(&payload);
        let time = VirtualTime::new();
        let store = MemStore::new(std::sync::Arc::new(time.clone()), 3);
        let name = ObjectKey::new("c1/b1/sst/0001").unwrap();
        store.poke(&name, Bytes::from(f.repeat(5)));
        let blob = Blob::new(
            std::sync::Arc::new(store),
            std::sync::Arc::new(time.clone()),
            BlobSettings::default(),
            9,
        );
        let settings = CacheSettings {
            ram_data_bytes: 4 << 20,
            ram_meta_bytes: 1 << 20,
            ram_shards: 1,
            pages: PageSettings {
                arena_bytes: 8 << 20,
                overflow_bytes: 0,
                span_bytes: 0,
                lock: PageLock::AllowUnlocked,
            },
            ..CacheSettings::default()
        };
        let cache = Cache::new(blob, None, &settings).unwrap();
        let obj = cache.object(name, None, CacheClass::Data);
        let refused = |e: Error| BlobError::Refused(e.to_string());
        let run = |raw: Bytes, sink: &mut PageSink<'_>| {
            let (page, _, mut d) = kept_page(sink, payload.len()).map_err(refused)?;
            d.decompress(&raw, page).map_err(refused)
        };
        let n = f.len() as u64;
        let len = u32::try_from(f.len()).unwrap();
        let inits = || INITS.with(std::cell::Cell::get);
        let before = inits();
        for (db, i, set_up) in [(1, 0, 1), (1, 1, 1), (1, 2, 1), (2, 3, 2), (2, 4, 2)] {
            let got = pscale_blob::block_on(&time, obj.read_decoded(db, i * n, len, &run));
            assert_eq!(&got.unwrap()[..], &payload[..]);
            assert_eq!(inits() - before, set_up, "block {i}");
        }
        assert_eq!(cache.stats().kept_workspaces, 1);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]
        /// The static path is the library's own one-shot decode.
        #[test]
        fn equals_the_heap_context(payload in proptest::collection::vec(0u8..16, 0..70_000)) {
            let f = frame(&payload);
            let mut dst = vec![0u8; payload.len()];
            let mut work = vec![0xAAu8; workspace_len()];
            decompress(&f, &mut dst, &mut work).unwrap();
            prop_assert_eq!(&dst, &zstd::bulk::decompress(&f, payload.len()).unwrap());
        }

        /// A kept decoder decodes frame after frame as a fresh context does, a failed frame
        /// included in between.
        #[test]
        fn a_kept_decoder_equals_a_fresh_context(
            payloads in proptest::collection::vec(proptest::collection::vec(0u8..16, 0..40_000), 1..6),
        ) {
            let mut d = HeapDecoder::new().unwrap();
            for p in &payloads {
                let f = frame(p);
                let mut dst = vec![0u8; p.len()];
                d.decompress(&f, &mut dst).unwrap();
                prop_assert_eq!(&dst, p);
                prop_assert!(d.decompress(&f[..f.len() / 2], &mut dst).is_err());
                prop_assert!(d.decompress(&f, &mut vec![0u8; p.len() + 1]).is_err());
            }
        }
    }
}
