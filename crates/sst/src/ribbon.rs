//! Standard Ribbon filter, band width 128, seven result bits (Dillinger and Walzer, 2021;
//! [SST format](../../../docs/design/sst-format.md) §6). No false negatives by construction;
//! a false-positive rate of 2⁻⁷.

use crate::block::prefetch;
use crate::codec::Cursor;
use crate::error::{Error, Result};
use xxhash_rust::xxh3::xxh3_64_with_seed;

/// Result bits per key.
pub const RESULT_BITS: u8 = 7;
/// The band width: a key's coefficient row spans this many slots.
const WIDTH: usize = 128;
/// Slots per key, as overhead over one: m ≈ n · (1 + 1/20).
const OVERHEAD_DIV: usize = 20;
/// Seeds tried at one size before the table grows.
const SEEDS_PER_SIZE: u32 = 8;
/// The domain bit that separates prefix hashes from whole-key hashes.
const PREFIX_DOMAIN: u64 = 1 << 63;

/// SplitMix64's finalizer.
fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The base hash of a whole key.
pub fn key_hash(key: &[u8]) -> u64 {
    xxh3_64_with_seed(key, 0)
}

/// The base hash of a key prefix: a different domain, so a prefix never matches a whole key.
pub fn prefix_hash(prefix: &[u8]) -> u64 {
    xxh3_64_with_seed(prefix, PREFIX_DOMAIN)
}

/// A base hash under seed `seed`: itself for seed 0, so a retry needs only the base hashes.
#[inline]
fn seeded(h: u64, seed: u32) -> u64 {
    if seed == 0 {
        h
    } else {
        mix(h ^ u64::from(seed).wrapping_mul(0x9E37_79B9_7F4A_7C15))
    }
}

/// Where a hash's row starts, its coefficients and its expected result bits.
#[inline]
fn row(h: u64, m: usize) -> (usize, u128, u8) {
    let start = ((u128::from(h) * (m - WIDTH + 1) as u128) >> 64) as usize;
    let coeff = (u128::from(mix(h)) << 64 | u128::from(mix(h ^ 0x9E37_79B9_7F4A_7C15))) | 1;
    let result = (mix(h ^ 0xD1B5_4A32_D192_ED03) & ((1 << RESULT_BITS) - 1)) as u8;
    (start, coeff, result)
}

/// Slots for `n` keys at the base overhead.
fn slots(n: usize) -> usize {
    (n + n.div_ceil(OVERHEAD_DIV)).max(WIDTH)
}

/// Words per result plane, including one zero word of padding so a query reads three words.
fn words(m: usize) -> usize {
    m.div_ceil(64) + 1
}

/// Appends a filter over the base hashes in `scratch.hashes` (from [`key_hash`] and
/// [`prefix_hash`]) to `out`, retrying seeds and growing the table until banding succeeds.
/// Buffers in `scratch` are reused between partitions.
pub fn build(scratch: &mut Scratch, out: &mut Vec<u8>) {
    let m = slots(scratch.hashes.len());
    build_from(scratch, out, m);
}

/// [`build`], starting from `m` slots.
fn build_from(scratch: &mut Scratch, out: &mut Vec<u8>, mut m: usize) {
    let n = scratch.hashes.len();
    let mut seed = 0u32;
    loop {
        for _ in 0..SEEDS_PER_SIZE {
            if band(seed, m, scratch) {
                encode(n, m, seed, scratch, out);
                return;
            }
            seed = seed.wrapping_add(1);
        }
        m += m.div_ceil(16);
    }
}

/// Reusable buffers for building filters.
#[derive(Debug, Default)]
pub struct Scratch {
    /// The current partition's hashes.
    pub hashes: Vec<u64>,
    sorted: Vec<u64>,
    coeff: Vec<u128>,
    result: Vec<u8>,
}

impl Scratch {
    /// Bytes held, for the writer's memory bound.
    pub fn held(&self) -> usize {
        (self.hashes.capacity() + self.sorted.capacity()) * 8
            + self.coeff.capacity() * 16
            + self.result.capacity()
    }
}

/// Bits of a seeded hash that bucket it for banding.
const BUCKET_BITS: u32 = 12;

/// Fills `out` with the seeded hashes in order of their top [`BUCKET_BITS`] bits, one counting
/// sort pass. A row's start is monotone in its hash, so banding in this order walks the table
/// nearly in order: a 64K-key partition's 1.1 MB of coefficients stops missing the cache at
/// every key.
fn by_start(hashes: &[u64], seed: u32, out: &mut Vec<u64>) {
    let mut count = [0u32; 1 << BUCKET_BITS];
    for &h in hashes {
        count[(seeded(h, seed) >> (64 - BUCKET_BITS)) as usize] += 1;
    }
    let mut at = 0u32;
    for c in &mut count {
        let n = *c;
        *c = at;
        at += n;
    }
    out.clear();
    out.resize(hashes.len(), 0);
    for &h in hashes {
        let x = seeded(h, seed);
        let b = &mut count[(x >> (64 - BUCKET_BITS)) as usize];
        out[*b as usize] = x;
        *b += 1;
    }
}

/// Gaussian elimination into the band; false when a key's row is dependent with a different
/// result (the seed is retried).
fn band(seed: u32, m: usize, s: &mut Scratch) -> bool {
    s.coeff.clear();
    s.coeff.resize(m, 0);
    s.result.clear();
    s.result.resize(m, 0);
    by_start(&s.hashes, seed, &mut s.sorted);
    'keys: for &h in &s.sorted {
        let (mut i, mut c, mut r) = row(h, m);
        loop {
            if s.coeff[i] == 0 {
                s.coeff[i] = c;
                s.result[i] = r;
                continue 'keys;
            }
            c ^= s.coeff[i];
            r ^= s.result[i];
            if c == 0 {
                if r == 0 {
                    continue 'keys; // the same hash twice
                }
                return false;
            }
            let tz = c.trailing_zeros();
            i += tz as usize;
            c >>= tz;
        }
    }
    true
}

/// Back-substitution, then the encoding `n ‖ m ‖ seed ‖ r ‖ planes`.
fn encode(n: usize, m: usize, seed: u32, s: &Scratch, out: &mut Vec<u8>) {
    let w = words(m);
    out.extend_from_slice(&(n as u32).to_le_bytes());
    out.extend_from_slice(&(m as u32).to_le_bytes());
    out.extend_from_slice(&seed.to_le_bytes());
    out.push(RESULT_BITS);
    let base = out.len();
    out.resize(base + usize::from(RESULT_BITS) * w * 8, 0);
    let mut state = [0u128; RESULT_BITS as usize];
    // Each plane's current 64-slot word, filled from its top bit down as `i` falls.
    let mut word = [0u64; RESULT_BITS as usize];
    for i in (0..m).rev() {
        let c = s.coeff[i];
        let r = s.result[i];
        for b in 0..usize::from(RESULT_BITS) {
            let st = state[b] << 1;
            let bit = u32::from((r >> b) & 1) ^ ((c & st).count_ones() & 1);
            state[b] = st | u128::from(bit);
            word[b] |= u64::from(bit) << (i % 64);
        }
        if i % 64 == 0 {
            for (b, wd) in word.iter_mut().enumerate() {
                let at = base + (b * w + i / 64) * 8;
                out[at..at + 8].copy_from_slice(&wd.to_le_bytes());
                *wd = 0;
            }
        }
    }
}

/// An encoded filter, borrowed.
#[derive(Clone, Copy, Debug)]
pub struct Filter<'a> {
    m: usize,
    seed: u32,
    words: usize,
    planes: &'a [u8],
}

impl<'a> Filter<'a> {
    /// Checks the header and sizes; the envelope's CRC has already covered the bytes.
    pub fn parse(buf: &'a [u8]) -> Result<Self> {
        let mut c = Cursor::new(buf);
        let _n = c.u32()?;
        let m = c.u32()? as usize;
        let seed = c.u32()?;
        if c.u8()? != RESULT_BITS || m < WIDTH {
            return Err(Error::Corrupt("filter header"));
        }
        let w = words(m);
        let planes = c.take(usize::from(RESULT_BITS) * w * 8)?;
        if !c.is_empty() {
            return Err(Error::Corrupt("filter length"));
        }
        Ok(Filter {
            m,
            seed,
            words: w,
            planes,
        })
    }

    /// Asks for the lines [`Filter::may_contain`] reads for `h`.
    #[inline]
    pub(crate) fn prefetch(&self, h: u64) {
        let (start, ..) = row(seeded(h, self.seed), self.m);
        for b in 0..usize::from(RESULT_BITS) {
            prefetch(self.planes.get((b * self.words + start / 64) * 8));
        }
    }

    /// False only if the base hash was not added.
    #[inline]
    pub fn may_contain(&self, h: u64) -> bool {
        let (start, coeff, want) = row(seeded(h, self.seed), self.m);
        let (word, shift) = (start / 64, start % 64);
        let mut got = 0u8;
        for b in 0..usize::from(RESULT_BITS) {
            let at = (b * self.words + word) * 8;
            let Some(w) = self.planes.get(at..).and_then(<[u8]>::first_chunk::<24>) else {
                return true; // Not so: `parse` found every plane whole.
            };
            let (lo, hi) = w.split_at(16);
            let lo = u128::from_le_bytes(lo.try_into().expect("16 bytes")) >> shift;
            let hi = u128::from(u64::from_le_bytes(hi.try_into().expect("8 bytes")));
            // Shifted in two steps: by 128 bits, for `shift` 0, is not a shift.
            let window = lo | (hi << 64 << (64 - shift));
            // Whether an odd number of bits is left: so for both halves as for their difference.
            let both = coeff & window;
            let half = both as u64 ^ (both >> 64) as u64;
            got |= ((half.count_ones() & 1) as u8) << b;
        }
        got == want
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filter_over(keys: &[Vec<u8>]) -> Vec<u8> {
        let mut s = Scratch::default();
        s.hashes.extend(keys.iter().map(|k| key_hash(k)));
        let mut out = Vec::new();
        build(&mut s, &mut out);
        out
    }

    #[test]
    fn no_false_negatives_and_about_one_percent_false_positives() {
        let keys: Vec<Vec<u8>> = (0..20_000u32)
            .map(|i| format!("k{i}").into_bytes())
            .collect();
        let bytes = filter_over(&keys);
        let f = Filter::parse(&bytes).unwrap();
        assert!(keys.iter().all(|k| f.may_contain(key_hash(k))));
        let fp = (0..100_000u32)
            .filter(|i| f.may_contain(key_hash(format!("x{i}").as_bytes())))
            .count();
        assert!(fp < 1_000, "false positives {fp} of 100000");
        assert!(bytes.len() * 8 < keys.len() * 8, "{} bytes", bytes.len());
    }

    #[test]
    fn tiny_and_empty_filters_work() {
        for n in [0usize, 1, 2, 127, 128, 129] {
            let keys: Vec<Vec<u8>> = (0..n).map(|i| vec![i as u8, 7]).collect();
            let bytes = filter_over(&keys);
            let f = Filter::parse(&bytes).unwrap();
            assert!(keys.iter().all(|k| f.may_contain(key_hash(k))), "n={n}");
        }
    }

    #[test]
    fn duplicate_hashes_band_and_prefixes_use_their_own_domain() {
        let keys = vec![b"a".to_vec(), b"a".to_vec()];
        let f_bytes = filter_over(&keys);
        assert!(Filter::parse(&f_bytes).unwrap().may_contain(key_hash(b"a")));
        assert_ne!(key_hash(b"ab"), prefix_hash(b"ab"));
    }

    const GOLDEN_M: usize = 311;
    const GOLDEN_SEED: u32 = 112;
    const GOLDEN_CRC: u32 = 1_738_527_929;
    const GOLDEN_PREFIX_HASH: u64 = 10_925_675_906_490_288_515;

    #[test]
    fn a_seed_that_fails_is_retried_and_the_table_grows() {
        // 300 keys cannot band in 128 slots under any seed: the builder must try its seeds, then
        // grow the table until they fit, and never drop a key.
        let mut s = Scratch::default();
        s.hashes.extend((0..300u64).map(mix));
        let mut out = Vec::new();
        build_from(&mut s, &mut out, WIDTH);
        let f = Filter::parse(&out).unwrap();
        assert!(s.hashes.iter().all(|&h| f.may_contain(h)));
        assert!(
            f.m >= 300 && f.seed >= SEEDS_PER_SIZE,
            "m {} seed {}",
            f.m,
            f.seed
        );
        assert!(s.held() > 0);
        // Golden: pins the seeded hash path and the prefix domain, which the checked-in
        // fixture (seed 0, whole keys) does not reach.
        let got = (
            f.m,
            f.seed,
            crate::codec::crc32c(&[&out]),
            prefix_hash(b"db1/"),
        );
        assert_eq!(got, (GOLDEN_M, GOLDEN_SEED, GOLDEN_CRC, GOLDEN_PREFIX_HASH));
    }

    #[test]
    fn corrupt_headers_are_refused() {
        let bytes = filter_over(&[b"a".to_vec()]);
        let mut bad = bytes.clone();
        bad[12] = 6;
        assert!(Filter::parse(&bad).is_err());
        assert!(Filter::parse(&bytes[..bytes.len() - 1]).is_err());
        let mut long = bytes.clone();
        long.push(0);
        assert!(Filter::parse(&long).is_err());
        let mut small = bytes;
        small[4..8].copy_from_slice(&5u32.to_le_bytes());
        assert!(Filter::parse(&small).is_err());
    }
}
