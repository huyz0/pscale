//! Digests: `md5` and the SHA-2 family. SHA-2 is the crypto module's. MD5
//! is computed here, because no approved module has it: it is a function
//! on values, and nothing's safety rests on it.

use super::kernel::{Bytea, Out, Text};
use super::string::put;
use super::table;
use crate::error::Result;
use crate::scalar::bytes::HEX;

table! {
    2311 "md5" (s: Text) -> Text |out| = md5_hex(s, out);
    2321 "md5" (b: Bytea) -> Text |out| = md5_hex(b, out);
    3419 "sha224" (b: Bytea) -> Bytea |out| = put(&pscale_crypto::sha224(b), out);
    3420 "sha256" (b: Bytea) -> Bytea |out| = put(&pscale_crypto::sha256(b), out);
    3421 "sha384" (b: Bytea) -> Bytea |out| = put(&pscale_crypto::sha384(b), out);
    3422 "sha512" (b: Bytea) -> Bytea |out| = put(&pscale_crypto::sha512(b), out);
}

fn md5_hex(b: &[u8], out: &mut Out<'_>) -> Result<()> {
    for x in md5(b) {
        out.put(&[HEX[usize::from(x >> 4)], HEX[usize::from(x & 15)]])?;
    }
    Ok(())
}

/// The whole part of `|sin(i + 1)| * 2^32`.
const SINES: [u32; 64] = [
    0xd76a_a478,
    0xe8c7_b756,
    0x2420_70db,
    0xc1bd_ceee,
    0xf57c_0faf,
    0x4787_c62a,
    0xa830_4613,
    0xfd46_9501,
    0x6980_98d8,
    0x8b44_f7af,
    0xffff_5bb1,
    0x895c_d7be,
    0x6b90_1122,
    0xfd98_7193,
    0xa679_438e,
    0x49b4_0821,
    0xf61e_2562,
    0xc040_b340,
    0x265e_5a51,
    0xe9b6_c7aa,
    0xd62f_105d,
    0x0244_1453,
    0xd8a1_e681,
    0xe7d3_fbc8,
    0x21e1_cde6,
    0xc337_07d6,
    0xf4d5_0d87,
    0x455a_14ed,
    0xa9e3_e905,
    0xfcef_a3f8,
    0x676f_02d9,
    0x8d2a_4c8a,
    0xfffa_3942,
    0x8771_f681,
    0x6d9d_6122,
    0xfde5_380c,
    0xa4be_ea44,
    0x4bde_cfa9,
    0xf6bb_4b60,
    0xbebf_bc70,
    0x289b_7ec6,
    0xeaa1_27fa,
    0xd4ef_3085,
    0x0488_1d05,
    0xd9d4_d039,
    0xe6db_99e5,
    0x1fa2_7cf8,
    0xc4ac_5665,
    0xf429_2244,
    0x432a_ff97,
    0xab94_23a7,
    0xfc93_a039,
    0x655b_59c3,
    0x8f0c_cc92,
    0xffef_f47d,
    0x8584_5dd1,
    0x6fa8_7e4f,
    0xfe2c_e6e0,
    0xa301_4314,
    0x4e08_11a1,
    0xf753_7e82,
    0xbd3a_f235,
    0x2ad7_d2bb,
    0xeb86_d391,
];

const START: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];

/// RFC 1321.
fn md5(b: &[u8]) -> [u8; 16] {
    let mut state = START;
    let (blocks, rest) = b.as_chunks::<64>();
    for block in blocks {
        add_block(&mut state, block);
    }
    // The rest, a one bit, zeros, and the length in bits.
    let mut tail = [0u8; 128];
    tail[..rest.len()].copy_from_slice(rest);
    tail[rest.len()] = 0x80;
    let end = if rest.len() < 56 { 64 } else { 128 };
    tail[end - 8..end].copy_from_slice(&(b.len() as u64 * 8).to_le_bytes());
    for block in tail[..end].as_chunks::<64>().0 {
        add_block(&mut state, block);
    }
    let mut out = [0; 16];
    for (to, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        *to = word.to_le_bytes();
    }
    out
}

fn add_block(state: &mut [u32; 4], block: &[u8; 64]) {
    let mut words = [0u32; 16];
    for (w, b) in words.iter_mut().zip(block.as_chunks::<4>().0) {
        *w = u32::from_le_bytes(*b);
    }
    let [mut a, mut b, mut c, mut d] = *state;
    // Four steps give each of `a`, `d`, `c` and `b` its next value, so the
    // names need no turning.
    macro_rules! round {
        ($from:literal, $f:expr, $word:expr, $turn:expr) => {
            round!(@four $from, $f, $word, $turn);
            round!(@four $from + 4, $f, $word, $turn);
            round!(@four $from + 8, $f, $word, $turn);
            round!(@four $from + 12, $f, $word, $turn);
        };
        (@four $i:expr, $f:expr, $word:expr, $turn:expr) => {
            round!(@step a, b, c, d, $i, $f, $word, $turn[0]);
            round!(@step d, a, b, c, $i + 1, $f, $word, $turn[1]);
            round!(@step c, d, a, b, $i + 2, $f, $word, $turn[2]);
            round!(@step b, c, d, a, $i + 3, $f, $word, $turn[3]);
        };
        (@step $a:ident, $b:ident, $c:ident, $d:ident, $i:expr, $f:expr, $word:expr, $turn:expr) => {
            $a = $a
                .wrapping_add($f($b, $c, $d))
                .wrapping_add(words[$word($i) % 16])
                .wrapping_add(SINES[$i])
                .rotate_left($turn)
                .wrapping_add($b);
        };
    }
    round!(
        0,
        |x: u32, y: u32, z: u32| z ^ (x & (y ^ z)),
        |i: usize| i,
        [7, 12, 17, 22]
    );
    round!(
        16,
        |x: u32, y: u32, z: u32| y ^ (z & (x ^ y)),
        |i: usize| 5 * i + 1,
        [5, 9, 14, 20]
    );
    round!(
        32,
        |x: u32, y: u32, z: u32| x ^ y ^ z,
        |i: usize| 3 * i + 5,
        [4, 11, 16, 23]
    );
    round!(
        48,
        |x: u32, y: u32, z: u32| y ^ (x | !z),
        |i: usize| 7 * i,
        [6, 10, 15, 21]
    );
    for (s, x) in state.iter_mut().zip([a, b, c, d]) {
        *s = s.wrapping_add(x);
    }
}
