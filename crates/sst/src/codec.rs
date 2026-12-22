//! Varints, fixed-width integers, CRC32C and the section envelope
//! (`payload ‖ codec ‖ crc32c`, [SST format](../../../docs/design/sst-format.md) §2).

use crate::error::{Error, Result};
use crc_fast::{CrcAlgorithm, Digest};
use std::fmt;

/// How a section's payload is compressed. The byte is part of the format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    /// Stored as is.
    None = 0,
    /// lz4 block format, for L0 and hot levels.
    Lz4 = 1,
    /// zstd, for compacted levels.
    Zstd = 2,
}

impl Codec {
    pub(crate) fn from_byte(b: u8) -> Result<Self> {
        match b {
            0 => Ok(Codec::None),
            1 => Ok(Codec::Lz4),
            2 => Ok(Codec::Zstd),
            _ => Err(Error::Corrupt("unknown codec byte")),
        }
    }
}

/// The zstd level for compacted levels: fast enough for compaction, ~3× on row data.
const ZSTD_LEVEL: i32 = 3;
/// Bytes the envelope adds after the payload.
pub const ENVELOPE_TRAILER: usize = 5;

/// CRC32C (Castagnoli) of the concatenation of `parts`.
pub fn crc32c(parts: &[&[u8]]) -> u32 {
    let mut d = Digest::new(CrcAlgorithm::Crc32Iscsi);
    for p in parts {
        d.update(p);
    }
    // The CRC-32 family's value fits the low 32 bits.
    (d.finalize() & 0xFFFF_FFFF) as u32
}

/// Appends `v` as LEB128.
pub fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// Appends a length-prefixed byte string.
pub fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
    put_varint(out, b.len() as u64);
    out.extend_from_slice(b);
}

/// A cursor over a byte slice that refuses to read past its end.
#[derive(Clone, Copy, Debug)]
pub struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    /// A cursor at the start of `buf`.
    #[inline]
    pub fn new(buf: &'a [u8]) -> Self {
        Cursor { buf, pos: 0 }
    }

    /// Bytes consumed so far.
    #[inline]
    pub fn pos(&self) -> usize {
        self.pos
    }

    /// True once every byte is consumed.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.pos == self.buf.len()
    }

    /// The next `n` bytes.
    #[inline]
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        // `let else`, not `ok_or`: that builds and drops the error on every good call.
        let Some(s) = self.buf.get(self.pos..).and_then(|rest| rest.get(..n)) else {
            return Err(Error::Corrupt("section ends early"));
        };
        self.pos += n;
        Ok(s)
    }

    /// One byte.
    #[inline]
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    /// A little-endian u16.
    #[inline]
    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    /// A little-endian u32.
    #[inline]
    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    /// A little-endian u64.
    #[inline]
    pub fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    /// A big-endian u64.
    #[inline]
    pub fn u64_be(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.array()?))
    }

    #[inline]
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let Some(a) = self.buf.get(self.pos..).and_then(<[u8]>::first_chunk) else {
            return Err(Error::Corrupt("section ends early"));
        };
        self.pos += N;
        Ok(*a)
    }

    /// A LEB128 u64. Lengths in blocks are nearly always one byte, or two for a value: those
    /// cases are inlined.
    #[inline(always)]
    pub fn varint(&mut self) -> Result<u64> {
        match self.buf.get(self.pos..) {
            Some(&[b, ..]) if b < 0x80 => {
                self.pos += 1;
                Ok(u64::from(b))
            }
            Some(&[a, b, ..]) if b < 0x80 => {
                self.pos += 2;
                Ok(u64::from(a & 0x7F) | u64::from(b) << 7)
            }
            _ => self.long_varint(),
        }
    }

    #[cold]
    fn long_varint(&mut self) -> Result<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.u8()?;
            v |= u64::from(b & 0x7F) << shift;
            if b < 0x80 {
                if shift == 63 && b > 1 {
                    break;
                }
                return Ok(v);
            }
        }
        Err(Error::Corrupt("varint overflows u64"))
    }

    /// A varint that must fit a `usize` no larger than `max`.
    #[inline(always)]
    pub fn len(&mut self, max: usize) -> Result<usize> {
        let v = self.varint()?;
        // As in `take`: no error is built on a good call.
        match usize::try_from(v) {
            Ok(n) if n <= max => Ok(n),
            _ => Err(Error::Corrupt("length out of bounds")),
        }
    }

    /// A length-prefixed byte string of at most `max` bytes.
    #[inline]
    pub fn bytes(&mut self, max: usize) -> Result<&'a [u8]> {
        let n = self.len(max)?;
        self.take(n)
    }
}

/// What [`compress`] reuses from one section to the next: its output buffer, grown once and
/// never cleared (so not re-zeroed per section), and one zstd context. A fresh zstd context per
/// call, as `zstd::bulk::compress_to_buffer` makes, allocates and resets its match tables every
/// time: 36% of a compaction's instructions were that `memset`.
#[derive(Default)]
pub struct Scratch {
    buf: Vec<u8>,
    zstd: Option<zstd::bulk::Compressor<'static>>,
    /// Bytes the zstd context holds (C allocations), as it last reported.
    zstd_bytes: usize,
}

impl fmt::Debug for Scratch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scratch")
            .field("buf", &self.buf.len())
            .field("zstd", &self.zstd.is_some())
            .finish()
    }
}

impl Scratch {
    /// Bytes held: the buffer's capacity and the zstd context's tables, which it keeps
    /// between sections.
    pub fn capacity(&self) -> usize {
        self.buf.capacity() + self.zstd_bytes
    }

    /// The first `n` bytes of the buffer, growing it (zeroed once) if it is shorter.
    fn take(&mut self, n: usize) -> &mut [u8] {
        if self.buf.len() < n {
            self.buf.resize(n, 0);
        }
        &mut self.buf[..n]
    }
}

/// Appends `payload ‖ codec` to `out`, compressed with `codec` when that saves at least 1/8 of
/// the bytes (a compressed payload starts with its length as a varint). `scratch` is reused.
pub fn compress(out: &mut Vec<u8>, payload: &[u8], codec: Codec, scratch: &mut Scratch) {
    let mut head = [0u8; 10];
    let head_len = varint_into(&mut head, payload.len() as u64);
    let done = match codec {
        Codec::None => None,
        Codec::Lz4 => {
            let dst = scratch.take(lz4_flex::block::get_maximum_output_size(payload.len()));
            let n = lz4_flex::block::compress_into(payload, dst)
                .expect("buffer sized by get_maximum_output_size");
            Some((Codec::Lz4, n))
        }
        Codec::Zstd => {
            let need = zstd::zstd_safe::compress_bound(payload.len());
            if scratch.zstd.is_none() {
                scratch.zstd =
                    Some(zstd::bulk::Compressor::new(ZSTD_LEVEL).expect("a valid zstd level"));
            }
            if scratch.buf.len() < need {
                scratch.buf.resize(need, 0);
            }
            let (buf, ctx) = (
                &mut scratch.buf[..need],
                scratch.zstd.as_mut().expect("set"),
            );
            let n = ctx
                .compress_to_buffer(payload, buf)
                .expect("buffer sized by compress_bound");
            scratch.zstd_bytes = ctx.context_mut().sizeof();
            Some((Codec::Zstd, n))
        }
    };
    let codec = match done {
        Some((c, n)) if head_len + n + (head_len + n) / 7 <= payload.len() => {
            out.extend_from_slice(&head[..head_len]);
            out.extend_from_slice(&scratch.buf[..n]);
            c
        }
        _ => {
            out.extend_from_slice(payload);
            Codec::None
        }
    };
    out.push(codec as u8);
}

/// Writes `v` as LEB128 into `out`, returning its length.
fn varint_into(out: &mut [u8; 10], mut v: u64) -> usize {
    let mut i = 0;
    while v >= 0x80 {
        out[i] = (v as u8) | 0x80;
        v >>= 7;
        i += 1;
    }
    out[i] = v as u8;
    i + 1
}

/// Decompresses `src` (after its length varint) into exactly `n` bytes.
pub fn decompress(codec: Codec, src: &[u8], n: usize) -> Result<Vec<u8>> {
    let mut v = vec![0u8; n];
    decompress_into(codec, src, &mut v)?;
    Ok(v)
}

/// Decompresses `src` (after its length varint) into `dst`, which it must fill exactly.
pub fn decompress_into(codec: Codec, src: &[u8], dst: &mut [u8]) -> Result<()> {
    let got = match codec {
        Codec::None => return Err(Error::Corrupt("decompress of a raw payload")),
        Codec::Lz4 => {
            lz4_flex::block::decompress_into(src, dst).map_err(|_| Error::Corrupt("lz4"))?
        }
        Codec::Zstd => {
            zstd::bulk::decompress_to_buffer(src, dst).map_err(|_| Error::Corrupt("zstd"))?
        }
    };
    if got != dst.len() {
        return Err(Error::Corrupt("decompressed length differs"));
    }
    Ok(())
}

/// Seals `payload` into an unencrypted envelope appended to `out` (the directory and the SST
/// set): `payload ‖ codec ‖ crc32c`. `scratch` is reused between calls.
pub fn seal(out: &mut Vec<u8>, payload: &[u8], codec: Codec, scratch: &mut Scratch) {
    let start = out.len();
    compress(out, payload, codec, scratch);
    let crc = crc32c(&[&out[start..]]);
    out.extend_from_slice(&crc.to_le_bytes());
}

/// An opened envelope: the payload, borrowed when stored uncompressed.
#[derive(Debug)]
pub enum Opened<'a> {
    /// The payload was stored as is.
    Borrowed(&'a [u8]),
    /// The payload was decompressed into a new buffer.
    Owned(Vec<u8>),
}

impl Opened<'_> {
    /// The payload bytes.
    pub fn bytes(&self) -> &[u8] {
        match self {
            Opened::Borrowed(b) => b,
            Opened::Owned(v) => v,
        }
    }
}

/// Checks an envelope's CRC, then decompresses its payload, refusing one larger than `max`.
pub fn open(env: &[u8], max: usize) -> Result<Opened<'_>> {
    if env.len() < ENVELOPE_TRAILER {
        return Err(Error::Corrupt("envelope shorter than its trailer"));
    }
    let (body, crc) = env.split_at(env.len() - 4);
    let want = u32::from_le_bytes([crc[0], crc[1], crc[2], crc[3]]);
    if crc32c(&[body]) != want {
        return Err(Error::Checksum);
    }
    let (payload, codec) = body.split_at(body.len() - 1);
    match Codec::from_byte(codec[0])? {
        Codec::None => Ok(Opened::Borrowed(payload)),
        c => {
            let mut cur = Cursor::new(payload);
            let n = cur.len(max)?;
            Ok(Opened::Owned(decompress(c, &payload[cur.pos()..], n)?))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varints_round_trip_at_every_width() {
        let mut out = Vec::new();
        let vals = [0, 1, 127, 128, 300, u32::MAX as u64, u64::MAX];
        for v in vals {
            put_varint(&mut out, v);
        }
        let mut c = Cursor::new(&out);
        for v in vals {
            assert_eq!(c.varint().unwrap(), v);
        }
        assert!(c.is_empty());
        assert!(Cursor::new(&[0xFF; 11]).varint().is_err());
        assert!(
            Cursor::new(&[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x02])
                .varint()
                .is_err()
        );
        assert!(Cursor::new(&[0x80]).varint().is_err());
    }

    #[test]
    fn envelopes_round_trip_and_detect_any_flip() {
        let payload: Vec<u8> = (0..4000u32).map(|i| (i % 7) as u8).collect();
        let mut scratch = Scratch::default();
        for codec in [Codec::None, Codec::Lz4, Codec::Zstd] {
            let mut env = Vec::new();
            seal(&mut env, &payload, codec, &mut scratch);
            assert_eq!(open(&env, 1 << 20).unwrap().bytes(), &payload[..]);
            if codec != Codec::None {
                assert!(env.len() < payload.len() / 2, "{codec:?} compressed");
            }
            for i in 0..env.len() {
                let mut bad = env.clone();
                bad[i] ^= 0x10;
                assert!(open(&bad, 1 << 20).is_err(), "{codec:?} flip at {i}");
            }
        }
    }

    #[test]
    fn incompressible_payloads_stay_raw() {
        let mut x = 0x1234_5678_9abc_def0u64;
        let payload: Vec<u8> = (0..1000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect();
        let mut env = Vec::new();
        seal(&mut env, &payload, Codec::Zstd, &mut Scratch::default());
        assert_eq!(env[payload.len()], Codec::None as u8);
        assert!(matches!(open(&env, 10).unwrap(), Opened::Borrowed(_)));
    }

    #[test]
    fn open_refuses_short_unknown_and_oversized() {
        assert!(open(&[1, 2], 10).is_err());
        let mut env = vec![9, 9, 9, 7];
        let crc = crc32c(&[&env]);
        env.extend_from_slice(&crc.to_le_bytes());
        assert!(matches!(open(&env, 10), Err(Error::Corrupt(_))));
        let payload = vec![0u8; 5000];
        let mut env = Vec::new();
        seal(&mut env, &payload, Codec::Lz4, &mut Scratch::default());
        assert!(open(&env, 100).is_err());
    }

    #[test]
    fn cursor_refuses_reads_past_the_end() {
        let mut c = Cursor::new(&[1, 2, 3]);
        assert!(c.u32().is_err());
        assert_eq!(c.u16().unwrap(), 0x0201);
        assert!(c.take(2).is_err());
        let mut out = Vec::new();
        put_bytes(&mut out, b"abc");
        assert!(Cursor::new(&out).bytes(2).is_err());
        assert_eq!(Cursor::new(&out).bytes(3).unwrap(), b"abc");
    }

    /// A reused `Scratch` compresses as a fresh one does: nothing of one section carries into
    /// the next, so outputs and their digests never depend on what a writer wrote before.
    #[test]
    fn a_reused_scratch_compresses_as_a_fresh_one() {
        let big: Vec<u8> = (0..200_000u32)
            .map(|i| (i % 253) as u8 ^ (i / 97) as u8)
            .collect();
        let small: Vec<u8> = (0..5_000u32).map(|i| (i % 31) as u8).collect();
        for codec in [Codec::Lz4, Codec::Zstd] {
            let mut reused = Scratch::default();
            let mut out = Vec::new();
            compress(&mut out, &big, codec, &mut reused);
            let mut again = Vec::new();
            compress(&mut again, &small, codec, &mut reused);
            let mut fresh = Vec::new();
            compress(&mut fresh, &small, codec, &mut Scratch::default());
            assert_eq!(again, fresh, "{codec:?}");
        }
        let mut s = Scratch::default();
        compress(&mut Vec::new(), &big, Codec::Zstd, &mut s);
        assert!(
            s.capacity() > s.buf.capacity(),
            "the zstd context is counted"
        );
    }
}
