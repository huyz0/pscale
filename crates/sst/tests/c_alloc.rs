//! AC-100: a zstd decode allocates nothing, counted at the C allocator. zstd allocates its
//! context with the C `malloc`, which a Rust `GlobalAlloc` never sees, so this test binary
//! interposes `malloc`, `calloc`, `realloc` and `posix_memalign` (Rust's own allocations go
//! through them too) and counts every call before forwarding it to glibc, so it builds only
//! where glibc is the C library.
#![cfg(all(target_os = "linux", target_env = "gnu"))]

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};

static CALLS: AtomicU64 = AtomicU64::new(0);

// glibc exports its allocator under these names, so the interposers can reach it.
#[allow(unsafe_code)]
unsafe extern "C" {
    fn __libc_malloc(size: usize) -> *mut c_void;
    fn __libc_calloc(n: usize, size: usize) -> *mut c_void;
    fn __libc_realloc(p: *mut c_void, size: usize) -> *mut c_void;
    fn __libc_memalign(align: usize, size: usize) -> *mut c_void;
}

/// # Safety
/// The C `malloc` contract, passed on unchanged.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn malloc(size: usize) -> *mut c_void {
    CALLS.fetch_add(1, Ordering::Relaxed);
    // SAFETY: glibc's own malloc, with the caller's arguments.
    unsafe { __libc_malloc(size) }
}

/// # Safety
/// The C `calloc` contract, passed on unchanged.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn calloc(n: usize, size: usize) -> *mut c_void {
    CALLS.fetch_add(1, Ordering::Relaxed);
    // SAFETY: glibc's own calloc, with the caller's arguments.
    unsafe { __libc_calloc(n, size) }
}

/// # Safety
/// The C `realloc` contract, passed on unchanged.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn realloc(p: *mut c_void, size: usize) -> *mut c_void {
    CALLS.fetch_add(1, Ordering::Relaxed);
    // SAFETY: glibc's own realloc, with the caller's arguments.
    unsafe { __libc_realloc(p, size) }
}

/// # Safety
/// The C `posix_memalign` contract, passed on unchanged.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_memalign(out: *mut *mut c_void, align: usize, size: usize) -> i32 {
    CALLS.fetch_add(1, Ordering::Relaxed);
    // SAFETY: glibc's own memalign, with an alignment the caller vouches for.
    let p = unsafe { __libc_memalign(align, size) };
    if p.is_null() {
        return 12; // ENOMEM
    }
    // SAFETY: the caller passes a valid out pointer.
    unsafe { out.write(p) };
    0
}

fn calls() -> u64 {
    CALLS.load(Ordering::Relaxed)
}

/// AC-100: the decode of a 32 KiB zstd block on the static context makes no allocation of any
/// kind, where the library's own one-shot decode, the reader's path before, allocates.
#[test]
fn a_zstd_decode_allocates_nothing_even_in_c() {
    let block: Vec<u8> = (0..32 * 1024u32)
        .map(|i| (i % 97) as u8 ^ (i / 512) as u8)
        .collect();
    let frame = zstd::bulk::compress(&block, 3).unwrap();
    let mut dst = vec![0u8; block.len()];
    let mut work = vec![0u8; pscale_sst::static_zstd::workspace_len()];
    let before = calls();
    pscale_sst::static_zstd::decompress(&frame, &mut dst, &mut work).unwrap();
    let static_calls = calls() - before;
    let before = calls();
    let n = zstd::bulk::decompress_to_buffer(&frame, &mut dst[..]).unwrap();
    let heap_calls = calls() - before;
    assert_eq!(n, block.len());
    assert_eq!(dst, block);
    assert!(
        heap_calls > 0,
        "the counter sees the heap context's allocation"
    );
    assert_eq!(
        static_calls, 0,
        "allocations in a static-context zstd decode"
    );
    a_zstd_section_payload_writes_without_allocating();
}

/// AC-100 through the read path's own step: a zstd section's payload, as `Payload::of` reads it,
/// written by `Payload::write` (the `Out` decode's last step) into buffers made beforehand,
/// makes no allocation either. Turning zstd back to the heap context there fails this. Called
/// from the one test, since the counter is the process's and tests run on parallel threads.
fn a_zstd_section_payload_writes_without_allocating() {
    use pscale_sst::codec::{self, Codec};
    use pscale_sst::crypt::Payload;
    let block: Vec<u8> = (0..32 * 1024u32).map(|i| (i % 89) as u8).collect();
    let (mut plain, mut scratch) = (Vec::new(), codec::Scratch::default());
    codec::compress(&mut plain, &block, Codec::Zstd, &mut scratch);
    let p = Payload::of(&plain, 64 * 1024).unwrap();
    assert_eq!((p.codec, p.len), (Codec::Zstd, block.len()));
    let mut dst = vec![0u8; p.len];
    let mut work = vec![0u8; p.work()];
    let before = calls();
    p.write(&plain, &mut dst, &mut work).unwrap();
    assert_eq!(calls() - before, 0, "allocations writing a zstd payload");
    assert_eq!(dst, block);
}
