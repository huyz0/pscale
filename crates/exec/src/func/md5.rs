//! MD5, of the strings of a column several at a time. It is computed here, because no approved
//! module has it: it is a function on values, and nothing's safety rests on it.

use super::kernel::{Arg, Bytea, Out, Reader, Text, bytes, one, validity};
use super::{Entry, Run};
use crate::batch::Sel;
use crate::error::Result;
use crate::eval::Val;
use crate::memory::MemoryBudget;
use crate::scalar::bytes::HEX;
use crate::types::TypeKind;

/// How many strings are digested at once: the words of the widest vectors.
const LANES: usize = 8;

const fn entry<A: Arg>(oid: u32, args: &'static [TypeKind]) -> Entry
where
    A: for<'a> Arg<Ref<'a> = &'a [u8]>,
{
    Entry {
        oid,
        name: "md5",
        args,
        ret: TypeKind::Text,
        stable: false,
        run: Run::Strict(
            |args, n, sel, env| column::<A>(args, n, sel, env.budget),
            |args, env| {
                one(TypeKind::Text, env.budget, |out| {
                    hex(&md5(A::of(&args[0])), out)
                })
            },
        ),
    }
}

pub(super) static TABLE: &[Entry] = &[
    entry::<Text>(2311, &[TypeKind::Text]),
    entry::<Bytea>(2321, &[TypeKind::Bytea]),
];

fn column<A>(
    args: &[Val<'_>],
    n: usize,
    sel: Sel<'_>,
    budget: Option<&MemoryBudget>,
) -> Result<Val<'static>>
where
    A: for<'a> Arg<Ref<'a> = &'a [u8]>,
{
    let strings = Reader::<A>::new(&args[0]);
    let valid = validity(args);
    let mut rows = Vec::with_capacity(sel.len());
    sel.for_each(|i| {
        if valid.as_ref().is_none_or(|v| v.get(i)) {
            rows.push(i as u32);
        }
    });
    let mut digests = vec![[0; 16]; n];
    let next = rows.iter().map(|&i| (i as usize, strings.get(i as usize)));
    each(next, |i, digest| digests[i] = digest);
    bytes(TypeKind::Text, args, n, sel, budget, |i, out| {
        hex(&digests[i], out)
    })
}

fn hex(digest: &[u8; 16], out: &mut Out<'_>) -> Result<()> {
    let mut text = [0; 32];
    for (to, x) in text.as_chunks_mut::<2>().0.iter_mut().zip(digest) {
        *to = [HEX[usize::from(x >> 4)], HEX[usize::from(x & 15)]];
    }
    out.put(&text)
}

/// The end of a string: its last bytes, a one bit, zeros, and its length in bits.
fn tail(b: &[u8]) -> ([u8; 128], usize) {
    let rest = b.as_chunks::<64>().1;
    let mut tail = [0u8; 128];
    tail[..rest.len()].copy_from_slice(rest);
    tail[rest.len()] = 0x80;
    let end = if rest.len() < 56 { 64 } else { 128 };
    tail[end - 8..end].copy_from_slice(&(b.len() as u64 * 8).to_le_bytes());
    (tail, end)
}

/// A string on its way through a lane.
struct Lane<'a> {
    row: usize,
    /// Its blocks left, but for the end's.
    blocks: &'a [[u8; 64]],
    /// The end, how long it is and how much of it is done.
    tail: [u8; 128],
    end: usize,
    at: usize,
}

impl<'a> Lane<'a> {
    fn new((row, b): (usize, &'a [u8])) -> Lane<'a> {
        let (tail, end) = tail(b);
        let blocks = b.as_chunks().0;
        Lane {
            row,
            blocks,
            tail,
            end,
            at: 0,
        }
    }

    /// The next block, if any is left.
    #[inline]
    fn next(&mut self) -> Option<&[u8; 64]> {
        if let Some((first, rest)) = self.blocks.split_first() {
            self.blocks = rest;
            return Some(first);
        }
        let block = self.tail[self.at..self.end].first_chunk();
        self.at += 64;
        block
    }

    fn is_done(&self) -> bool {
        self.blocks.is_empty() && self.at >= self.end
    }
}

/// Gives `done` the digest of each of `strings`, under its number. A lane that is done with a
/// string takes the next, so that strings of any lengths fill the lanes.
fn each<'a>(
    mut strings: impl Iterator<Item = (usize, &'a [u8])>,
    mut done: impl FnMut(usize, [u8; 16]),
) {
    let mut lanes: [Option<Lane<'a>>; LANES] =
        std::array::from_fn(|_| strings.next().map(Lane::new));
    let mut state = START.map(|s| [s; LANES]);
    while lanes.iter().any(Option::is_some) {
        let mut words = [[0; LANES]; 16];
        for (l, lane) in lanes.iter_mut().enumerate() {
            // An empty lane digests zeros, which no one reads.
            if let Some(block) = lane.as_mut().and_then(Lane::next) {
                load(&mut words, l, block);
            }
        }
        add_block(&mut state, &words);
        for (l, lane) in lanes.iter_mut().enumerate() {
            if let Some(string) = lane.take_if(|s| s.is_done()) {
                done(string.row, digest(&state, l));
                for (s, start) in state.iter_mut().zip(START) {
                    s[l] = start;
                }
                *lane = strings.next().map(Lane::new);
            }
        }
    }
}

/// RFC 1321.
fn md5(b: &[u8]) -> [u8; 16] {
    let mut state = START.map(|s| [s]);
    let (tail, end) = tail(b);
    let ends = tail[..end].as_chunks().0;
    for block in b.as_chunks().0.iter().chain(ends) {
        let mut words = [[0]; 16];
        load(&mut words, 0, block);
        add_block(&mut state, &words);
    }
    digest(&state, 0)
}

#[inline]
fn load<const L: usize>(words: &mut [[u32; L]; 16], lane: usize, block: &[u8; 64]) {
    for (w, b) in words.iter_mut().zip(block.as_chunks::<4>().0) {
        w[lane] = u32::from_le_bytes(*b);
    }
}

fn digest<const L: usize>(state: &[[u32; L]; 4], lane: usize) -> [u8; 16] {
    let mut out = [0; 16];
    for (to, words) in out.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        *to = words[lane].to_le_bytes();
    }
    out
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

/// Adds a block to the digest in each lane.
fn add_block<const L: usize>(state: &mut [[u32; L]; 4], words: &[[u32; L]; 16]) {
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
            for l in 0..L {
                $a[l] = $a[l]
                    .wrapping_add($f($b[l], $c[l], $d[l]))
                    .wrapping_add(words[$word($i) % 16][l])
                    .wrapping_add(SINES[$i])
                    .rotate_left($turn)
                    .wrapping_add($b[l]);
            }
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
        for (s, x) in s.iter_mut().zip(x) {
            *s = s.wrapping_add(x);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every length around a block's end, and lanes that get strings of very different lengths:
    /// each digest is that of the string alone, whose own is checked against Postgres's.
    #[test]
    fn lanes_do_not_mix() {
        let text: Vec<u8> = (0..2000u32).map(|i| (i * 31 % 251) as u8).collect();
        let lengths = (0..200).chain([2000, 0, 1000, 64, 1, 1999, 55, 56, 63, 64, 65, 0]);
        let strings: Vec<&[u8]> = lengths.map(|n| &text[2000 - n..]).collect();
        for from in [0, 150, strings.len() - 3, strings.len()] {
            let mut seen = 0;
            let rest = strings.iter().copied().enumerate().skip(from);
            each(rest, |i, digest| {
                assert_eq!(digest, md5(strings[i]), "{i}");
                seen += 1;
            });
            assert_eq!(seen, strings.len() - from);
        }
    }
}
