//! Postgres's pseudorandom generator (`pg_prng.c`, xoroshiro128**), so that
//! `setseed` makes the same numbers follow.

/// The generator's state, never all zeroes.
#[derive(Clone, Debug)]
pub(crate) struct Prng(u64, u64);

/// `splitmix64`: the next of the numbers a state is filled from.
fn mix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let v = (*state ^ (*state >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let v = (v ^ (v >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    v ^ (v >> 31)
}

impl Prng {
    /// A generator in this state.
    pub(crate) fn new(a: u64, b: u64) -> Prng {
        if (a, b) == (0, 0) {
            // Knuth's parameters, as any would do.
            return Prng(0x5851_F42D_4C95_7F2D, 0x1405_7B7E_F767_814F);
        }
        Prng(a, b)
    }

    /// `pg_prng_fseed`: `setseed`'s state for a number from -1 to 1.
    pub(crate) fn seeded(seed: f64) -> Prng {
        let mut state = (((1u64 << 52) - 1) as f64 * seed) as i64 as u64;
        let a = mix(&mut state);
        Prng::new(a, mix(&mut state))
    }

    #[inline]
    pub(crate) fn next(&mut self) -> u64 {
        let (a, x) = (self.0, self.1 ^ self.0);
        let v = a.wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        self.0 = a.rotate_left(24) ^ x ^ (x << 16);
        self.1 = x.rotate_left(37);
        v
    }

    /// A number from 0 up to and including `most`.
    #[inline]
    pub(crate) fn up_to(&mut self, most: u64) -> u64 {
        if most == 0 {
            return 0;
        }
        // Under twice `most`, so on average two are drawn at the most.
        let shift = most.leading_zeros();
        loop {
            let v = self.next() >> shift;
            if v <= most {
                return v;
            }
        }
    }

    /// A number from `least` up to and including `most`, which is no less.
    #[inline]
    pub(crate) fn between(&mut self, least: i64, most: i64) -> i64 {
        least.wrapping_add(self.up_to(most.wrapping_sub(least) as u64) as i64)
    }

    /// A number from 0 to below 1.
    #[inline]
    pub(crate) fn unit(&mut self) -> f64 {
        const SCALE: f64 = 1.0 / (1u64 << 52) as f64;
        (self.next() >> 12) as f64 * SCALE
    }

    /// A number from the normal distribution around 0 with deviation 1.
    pub(crate) fn normal(&mut self) -> f64 {
        let a = 1.0 - self.unit();
        let b = 1.0 - self.unit();
        (-2.0 * a.ln()).sqrt() * (2.0 * std::f64::consts::PI * b).sin()
    }
}

#[cfg(test)]
mod tests {
    use super::Prng;

    #[test]
    fn a_state_is_never_all_zeroes() {
        let mut p = Prng::new(0, 0);
        assert_ne!((p.next(), p.next()), (0, 0));
        assert_eq!((p.0 == 0, p.1 == 0), (false, false));
    }

    #[test]
    fn every_number_of_a_range_is_drawn_and_no_other() {
        let mut p = Prng::seeded(0.25);
        for (least, most) in [(-3, 3), (0, 1), (5, 5), (i64::MAX - 2, i64::MAX)] {
            let mut seen = [false; 7];
            for _ in 0..500 {
                let v = p.between(least, most);
                assert!((least..=most).contains(&v), "{v}");
                seen[(v - least) as usize] = true;
            }
            let all = (most - least) as usize + 1;
            assert_eq!(seen.iter().filter(|s| **s).count(), all);
        }
        let ends = [i64::MIN, i64::MAX];
        assert!((0..100).any(|_| p.between(ends[0], ends[1]) < 0));
    }
}
