//! zstd decoding on a context placed in caller-owned memory (decision OQ-54, closing OQ-48's
//! gap): `ZSTD_initStaticDCtx` lays the decoder's state, its literal buffer included, over a
//! workspace the caller hands in, so a section's plaintext never touches the heap. On the read
//! path that workspace is a managed page of `pscale-cache`, zeroed when the decode ends.
//!
//! A static context never allocates: zstd refuses, rather than allocates, anything that would
//! not fit (a dictionary, a streaming window), and a one-shot frame decode needs neither.

use crate::error::{Error, Result};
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

/// The FFI calls, over an aligned workspace of at least `estimate()` bytes.
#[allow(unsafe_code)]
fn decode(src: &[u8], dst: &mut [u8], work: &mut [u8]) -> Result<usize> {
    // SAFETY: `work` is a live, exclusively borrowed, 8-byte aligned buffer of at least
    // `ZSTD_estimateDCtxSize()` bytes (checked by `decompress`); zstd keeps no pointer to it
    // past this function, since the context lives only in `work` and is not used again.
    let dctx =
        unsafe { zstd_sys::ZSTD_initStaticDCtx(work.as_mut_ptr().cast::<c_void>(), work.len()) };
    if dctx.is_null() {
        return Err(Error::Internal("zstd workspace refused"));
    }
    // SAFETY: `dctx` was just initialised over `work`, which outlives the call; `dst` and `src`
    // are valid for their lengths, do not overlap `work` (three distinct borrows), and zstd
    // writes at most `dst.len()` bytes.
    let n = unsafe {
        zstd_sys::ZSTD_decompressDCtx(
            dctx,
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
    }
}
