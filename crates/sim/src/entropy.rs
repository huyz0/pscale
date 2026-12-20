//! Seeded randomness: every random choice in a simulation comes from here.
//!
//! xoshiro256** seeded through splitmix64: small, fast, and the same stream
//! on every platform and compiler, which a reproducible seed requires.

/// A seeded pseudo-random stream.
#[derive(Clone, Debug)]
pub struct Entropy {
    s: [u64; 4],
}

impl Entropy {
    /// A stream fully determined by `seed`.
    pub fn new(seed: u64) -> Self {
        let mut x = seed;
        let mut next = || {
            x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = x;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        Self {
            s: [next(), next(), next(), next()],
        }
    }

    /// The next 64 random bits.
    pub fn next_u64(&mut self) -> u64 {
        let result = self.s[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = self.s[1] << 17;
        self.s[2] ^= self.s[0];
        self.s[3] ^= self.s[1];
        self.s[1] ^= self.s[2];
        self.s[0] ^= self.s[3];
        self.s[2] ^= t;
        self.s[3] = self.s[3].rotate_left(45);
        result
    }

    /// A uniform value in `[0, 1)`, with 53 bits of precision.
    pub fn unit(&mut self) -> f64 {
        // 2^-53: the top 53 bits fill an f64 mantissa exactly.
        (self.next_u64() >> 11) as f64 * (1.0 / 9_007_199_254_740_992.0)
    }

    /// A uniform value in `[0, n)`; `n` must be positive.
    pub fn below(&mut self, n: u64) -> u64 {
        assert!(n > 0, "below(0) has no value to return");
        // Lemire's multiply-shift; the bias is under n / 2^64, negligible here.
        ((u128::from(self.next_u64()) * u128::from(n)) >> 64) as u64
    }

    /// True with probability `p`, clamped to `[0, 1]`.
    pub fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }

    /// An independent stream derived from this one, for a component that must
    /// not shift every other component's draws when it draws more or fewer.
    pub fn fork(&mut self) -> Self {
        Self::new(self.next_u64())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_stream() {
        let (mut a, mut b) = (Entropy::new(7), Entropy::new(7));
        for _ in 0..1000 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
    }

    #[test]
    fn different_seeds_differ() {
        let (mut a, mut b) = (Entropy::new(1), Entropy::new(2));
        let same = (0..64).filter(|_| a.next_u64() == b.next_u64()).count();
        assert_eq!(same, 0);
    }

    #[test]
    fn stream_is_pinned() {
        // A change of generator changes every recorded seed's trace; this
        // makes that change visible instead of silent.
        let mut e = Entropy::new(0);
        assert_eq!(e.next_u64(), 0x99EC_5F36_CB75_F2B4);
    }

    #[test]
    fn unit_and_below_stay_in_range() {
        let mut e = Entropy::new(3);
        for _ in 0..10_000 {
            let u = e.unit();
            assert!((0.0..1.0).contains(&u));
            assert!(e.below(6) < 6);
        }
        assert_eq!(e.below(1), 0);
    }

    #[test]
    fn below_covers_every_value() {
        let mut e = Entropy::new(4);
        let mut seen = [0u32; 6];
        for _ in 0..6_000 {
            seen[e.below(6) as usize] += 1;
        }
        assert!(seen.iter().all(|&n| (800..1200).contains(&n)), "{seen:?}");
    }

    #[test]
    #[should_panic(expected = "below(0)")]
    fn below_zero_panics() {
        Entropy::new(5).below(0);
    }

    #[test]
    fn chance_extremes() {
        let mut e = Entropy::new(6);
        assert!((0..1000).all(|_| !e.chance(0.0)));
        assert!((0..1000).all(|_| e.chance(1.0)));
        let hits = (0..10_000).filter(|_| e.chance(0.25)).count();
        assert!((2_200..2_800).contains(&hits), "{hits}");
    }

    #[test]
    fn fork_is_deterministic_and_independent() {
        let (mut a, mut b) = (Entropy::new(9), Entropy::new(9));
        let (mut fa, mut fb) = (a.fork(), b.fork());
        assert_eq!(fa.next_u64(), fb.next_u64());
        assert_ne!(fa.next_u64(), a.next_u64());
    }
}
