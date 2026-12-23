//! The `u64`s that numerics sort by.

use super::Normal;
use crate::types::Numeric;

const SIGN: u64 = 1 << 63;

/// What a finite value's key stays below, on either side of zero: the special ones are past it.
const MOST: i64 = 1 << 62;

const TENS: [i64; 19] = {
    let mut t = [1; 19];
    let mut i = 1;
    while i < t.len() {
        t[i] = t[i - 1] * 10;
        i += 1;
    }
    t
};

/// Fills `out` with a key for each of `rows` and the row, the key changed by `flip`: the values as
/// whole numbers of the smallest digit that any has or, where one does not fit so, of a digit at
/// which all fit, rounded down.
pub(super) fn keys(v: &[Numeric], rows: &[u32], flip: u64, out: &mut Vec<(u64, u32)>) -> Normal {
    let finite = || {
        let all = rows.iter().map(|&i| v[i as usize]);
        all.filter(|x| !x.is_special())
    };
    let scale = finite().map(|x| x.scale).max().unwrap_or(0);
    let from = out.len();
    let exact = rows.iter().try_for_each(|&i| {
        let x = v[i as usize];
        let key = match x.is_special() {
            true => special(x),
            false => i64::try_from(x.mantissa)
                .ok()
                .zip(TENS.get(usize::from(scale - x.scale)))
                .and_then(|(m, ten)| m.checked_mul(*ten))
                .filter(|k| (-MOST..MOST).contains(k))?,
        };
        out.push((key as u64 ^ SIGN ^ flip, i));
        Some(())
    });
    if exact.is_some() {
        return Normal::Whole;
    }
    out.truncate(from);
    // The most digits before the point: with those after it, 18 in all are kept.
    let digits = |x: Numeric| match x.mantissa.unsigned_abs().checked_ilog10() {
        Some(log) => log as i32 + 1 - i32::from(x.scale),
        None => i32::MIN,
    };
    let kept = 18_i32.saturating_sub(finite().map(digits).max().unwrap_or(0));
    out.extend(rows.iter().map(|&i| {
        let x = v[i as usize];
        let key = match x.is_special() {
            true => special(x),
            false => rounded(x, kept),
        };
        (key as u64 ^ SIGN ^ flip, i)
    }));
    Normal::Prefix
}

/// The sizes of a list's finite values, for a unit that several lists have in common.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::ops) struct Sizes {
    /// The most digits after the point.
    pub(super) scale: u16,
    /// The most digits before it, less than none for a small fraction; `None` if all are zero.
    pub(super) digits: Option<i32>,
}

impl Sizes {
    pub(in crate::ops) fn of(v: &[Numeric], rows: impl Iterator<Item = usize>) -> Sizes {
        let mut all = Sizes::default();
        // The largest of the values in a row that have one scale: few logarithms.
        let mut run = (0, 0);
        for x in rows.map(|i| v[i]).filter(|x| !x.is_special()) {
            if x.scale != run.0 {
                all.add(run);
                run = (x.scale, 0);
            }
            run.1 = run.1.max(x.mantissa.unsigned_abs());
        }
        all.add(run);
        all
    }

    fn add(&mut self, (scale, most): (u16, u128)) {
        let digits = most
            .checked_ilog10()
            .map(|log| log as i32 + 1 - i32::from(scale));
        *self = self.and(Sizes { scale, digits });
    }

    /// Those of two lists together.
    pub(in crate::ops) fn and(self, other: Sizes) -> Sizes {
        Sizes {
            scale: self.scale.max(other.scale),
            digits: self.digits.max(other.digits),
        }
    }
}

/// [`keys`] in the unit for `sizes`, which are at least those of `rows`: keys of two lists in one
/// unit are in the values' order, too.
pub(super) fn keys_in(
    v: &[Numeric],
    rows: &[u32],
    flip: u64,
    out: &mut Vec<(u64, u32)>,
    sizes: Sizes,
) -> Normal {
    let digits = sizes.digits.unwrap_or(i32::MIN);
    let scale = i32::from(sizes.scale);
    // 18 digits stay below `MOST`.
    let exact = digits.saturating_add(scale) <= 18;
    let kept = if exact {
        scale
    } else {
        18_i32.saturating_sub(digits)
    };
    out.extend(rows.iter().map(|&i| {
        let x = v[i as usize];
        let key = match x.is_special() {
            true => special(x),
            false => rounded(x, kept),
        };
        (key as u64 ^ SIGN ^ flip, i)
    }));
    if exact { Normal::Whole } else { Normal::Prefix }
}

fn special(x: Numeric) -> i64 {
    match x.mantissa {
        -1 => i64::MIN,
        1 => i64::MAX - 1,
        _ => i64::MAX,
    }
}

/// `x` as a whole number of the `kept`th digit after the point, which has at most 18 digits.
fn rounded(x: Numeric, kept: i32) -> i64 {
    let more = kept.saturating_sub(i32::from(x.scale));
    let whole = match (10_i128.checked_pow(more.unsigned_abs()), more >= 0) {
        // Nothing but zero has so few digits.
        (None, true) => 0,
        (Some(ten), true) => x.mantissa * ten,
        (None, false) => x.mantissa.signum().min(0),
        (Some(ten), false) => x.mantissa.div_euclid(ten),
    };
    whole as i64
}
