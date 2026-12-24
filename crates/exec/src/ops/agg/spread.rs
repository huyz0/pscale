//! The aggregates over sums of squares: variance and standard deviation,
//! exact for integers and `numeric` (`numeric_stddev_internal`) and by
//! Youngs-Cramer for floats (`float8_accum`), and the regression
//! functions of two arguments (`float8_regr_accum`).

use super::accum::{Regression, float8_accum};
use crate::batch::{Column, Values};
use crate::error::Result;
use crate::expr::{AggFunc, Regr};
use crate::ops::agg::state::mismatch;
use crate::scalar::numeric::{div_scale_of, overflow, pow10, widen};
use crate::scalar::wide::Wide;
use crate::types::{Numeric, TypeKind};

/// Which of the four: over `n` or `n - 1`, and its root or not.
#[derive(Clone, Copy)]
pub(super) struct Kind {
    sample: bool,
    root: bool,
}

impl Kind {
    pub(super) fn of(func: AggFunc) -> Option<Kind> {
        let (sample, root) = match func {
            AggFunc::VarPop => (false, false),
            AggFunc::VarSamp => (true, false),
            AggFunc::StddevPop => (false, true),
            AggFunc::StddevSamp => (true, true),
            _ => return None,
        };
        Some(Kind { sample, root })
    }
}

/// `n`, the sum and the sum of squares of integers; the squares' in 192
/// bits.
#[derive(Clone, Copy, Default)]
pub(super) struct Ints {
    n: i64,
    sum: i128,
    low: u128,
    high: u64,
}

/// The same of `numeric` values, both sums at the largest scale seen, in
/// 256 bits for the squares'.
#[derive(Clone, Copy, Default)]
pub(super) struct Nums {
    n: i64,
    /// A value was `NaN` or infinite, so the result is `NaN`.
    nan: bool,
    scale: u16,
    /// How many of the values have that scale; without them it would be another.
    widest: i64,
    sum: i128,
    /// The sum of squares: its low 128 bits and the high ones.
    squares: (u128, u128),
}

/// `float8_accum`'s `N`, `Sx`, `Sxx`.
pub(super) type Floats = [f64; 3];

/// Per group, what the values seen add up to.
pub(super) enum Spread {
    Ints(Kind, Vec<Ints>),
    Nums(Kind, Vec<Nums>),
    Floats(Kind, Vec<Floats>),
    Regr(Regr, Vec<Regression>),
}

/// Runs `$do` on the groups, whatever each holds.
macro_rules! groups {
    ($self:expr, $v:ident => $do:expr) => {
        match $self {
            Spread::Ints(_, $v) => $do,
            Spread::Nums(_, $v) => $do,
            Spread::Floats(_, $v) => $do,
            Spread::Regr(_, $v) => $do,
        }
    };
}
pub(super) use groups;

impl Spread {
    /// The state of `func` over values of `kind`, if it is one of these.
    pub(super) fn new(func: AggFunc, kind: TypeKind) -> Option<Spread> {
        if let AggFunc::Regr(f) = func {
            return Some(Spread::Regr(f, Vec::new()));
        }
        let k = Kind::of(func)?;
        Some(match kind {
            TypeKind::Int2 | TypeKind::Int4 | TypeKind::Int8 => Spread::Ints(k, Vec::new()),
            TypeKind::Numeric => Spread::Nums(k, Vec::new()),
            TypeKind::Float4 | TypeKind::Float8 => Spread::Floats(k, Vec::new()),
            _ => return None,
        })
    }

    pub(super) fn resize(&mut self, n: usize) {
        groups!(self, v => v.resize(n, Default::default()));
    }

    pub(super) fn bytes(&self) -> usize {
        groups!(self, v => v.capacity() * size_of_val_in(v))
    }

    /// Adds the values of `c` (and `second`) on `rows`, none of them null.
    pub(super) fn update(
        &mut self,
        c: &Column,
        second: Option<&Column>,
        rows: impl Iterator<Item = usize>,
        gid: &[u32],
    ) -> Result<()> {
        match (self, &c.values) {
            (Spread::Ints(_, g), Values::I16(v)) => {
                rows.for_each(|r| g[gid[r] as usize].add(v[r].into()));
            }
            (Spread::Ints(_, g), Values::I32(v)) => {
                rows.for_each(|r| g[gid[r] as usize].add(v[r].into()));
            }
            (Spread::Ints(_, g), Values::I64(v)) => {
                rows.for_each(|r| g[gid[r] as usize].add(v[r]));
            }
            (Spread::Nums(_, g), Values::Numeric(v)) => {
                for r in rows {
                    g[gid[r] as usize].add(v[r])?;
                }
            }
            (Spread::Floats(_, g), Values::F32(v)) => {
                for r in rows {
                    let [n, sx, sxx] = &mut g[gid[r] as usize];
                    float8_accum(n, sx, sxx, v[r].into())?;
                }
            }
            (Spread::Floats(_, g), Values::F64(v)) => {
                for r in rows {
                    let [n, sx, sxx] = &mut g[gid[r] as usize];
                    float8_accum(n, sx, sxx, v[r])?;
                }
            }
            // `int8inc_float8_float8`: it adds nothing up, so nothing overflows.
            (Spread::Regr(Regr::Count, g), _) => {
                rows.for_each(|r| g[gid[r] as usize].count_one());
            }
            (Spread::Regr(_, g), Values::F64(y)) => {
                let Some(Values::F64(x)) = second.map(|c| &c.values) else {
                    return Err(mismatch(second.unwrap_or(c)));
                };
                for r in rows {
                    g[gid[r] as usize].add(y[r], x[r])?;
                }
            }
            _ => return Err(mismatch(c)),
        }
        Ok(())
    }

    /// Takes back values of the first group, none of them null; false if it cannot: sums of floats
    /// would round otherwise than those that never had them.
    pub(super) fn take_back(&mut self, c: &Column, mut rows: impl Iterator<Item = usize>) -> bool {
        match (self, &c.values) {
            (Spread::Ints(_, g), Values::I16(v)) => {
                rows.for_each(|r| g[0].take_back(v[r].into()));
            }
            (Spread::Ints(_, g), Values::I32(v)) => {
                rows.for_each(|r| g[0].take_back(v[r].into()));
            }
            (Spread::Ints(_, g), Values::I64(v)) => rows.for_each(|r| g[0].take_back(v[r])),
            (Spread::Nums(_, g), Values::Numeric(v)) => return rows.all(|r| g[0].take_back(v[r])),
            _ => return false,
        }
        true
    }

    /// The results of groups `from..to`; `flag` is told which are not null.
    pub(super) fn finish(
        &self,
        from: usize,
        to: usize,
        flag: &mut dyn FnMut(bool),
    ) -> Result<Values> {
        fn all<G, T: Default>(
            groups: &[G],
            flag: &mut dyn FnMut(bool),
            f: impl Fn(&G) -> Result<Option<T>>,
        ) -> Result<Vec<T>> {
            groups
                .iter()
                .map(|g| {
                    let v = f(g)?;
                    flag(v.is_some());
                    Ok(v.unwrap_or_default())
                })
                .collect()
        }
        Ok(match self {
            Spread::Ints(k, g) => Values::Numeric(all(&g[from..to], flag, |g| g.result(*k))?),
            Spread::Nums(k, g) => Values::Numeric(all(&g[from..to], flag, |g| g.result(*k))?),
            Spread::Floats(k, g) => {
                Values::F64(all(&g[from..to], flag, |g| Ok(float_result(g, *k)))?)
            }
            Spread::Regr(Regr::Count, g) => {
                Values::I64(all(&g[from..to], flag, |g| Ok(Some(g.count())))?)
            }
            Spread::Regr(f, g) => Values::F64(all(&g[from..to], flag, |g| Ok(g.result(*f)))?),
        })
    }
}

/// The bytes of one element.
fn size_of_val_in<T>(_: &[T]) -> usize {
    size_of::<T>()
}

/// `float8_var_pop` and the like.
fn float_result([n, _, sxx]: &Floats, k: Kind) -> Option<f64> {
    let over = if k.sample { n - 1.0 } else { *n };
    if over <= 0.0 {
        return None;
    }
    let v = sxx / over;
    Some(if k.root { v.sqrt() } else { v })
}

impl Ints {
    #[inline]
    fn add(&mut self, x: i64) {
        self.n += 1;
        self.sum += i128::from(x);
        let square = i128::from(x) * i128::from(x);
        let carry;
        (self.low, carry) = self.low.overflowing_add(square as u128);
        self.high += u64::from(carry);
    }

    /// Takes back a value that was added.
    #[inline]
    fn take_back(&mut self, x: i64) {
        self.n -= 1;
        self.sum -= i128::from(x);
        let square = i128::from(x) * i128::from(x);
        let borrow;
        (self.low, borrow) = self.low.overflowing_sub(square as u128);
        self.high -= u64::from(borrow);
    }

    fn result(&self, k: Kind) -> Result<Option<Numeric>> {
        let squares = Wide::from((self.low, u128::from(self.high)));
        let sum = Wide::square(self.sum.unsigned_abs());
        result(self.n, &sum, &squares, 0, k)
    }
}

impl Nums {
    #[inline]
    fn add(&mut self, x: Numeric) -> Result<()> {
        self.n += 1;
        if x.is_special() {
            self.nan = true;
        }
        if self.nan {
            return Ok(());
        }
        if x.scale > self.scale {
            self.rescale(x.scale)?;
            self.widest = 0;
        }
        self.widest += i64::from(x.scale == self.scale);
        let (m, square) = self.squared(x)?;
        self.sum = self.sum.checked_add(m).ok_or_else(overflow)?;
        let (low, carry) = self.squares.0.overflowing_add(square.0);
        let high = self.squares.1.checked_add(square.1);
        let high = high.and_then(|h| h.checked_add(carry.into()));
        self.squares = (low, high.ok_or_else(overflow)?);
        Ok(())
    }

    /// `x` at the sums' scale, and its square.
    #[inline]
    fn squared(&self, x: Numeric) -> Result<(i128, (u128, u128))> {
        let m = match x.scale == self.scale {
            true => x.mantissa,
            false => widen(x, self.scale)?,
        };
        let size = m.unsigned_abs();
        let square = match u64::try_from(size) {
            Ok(s) => (u128::from(s) * u128::from(s), 0),
            Err(_) => Wide::square(size).to_halves().ok_or_else(overflow)?,
        };
        Ok((m, square))
    }

    /// Takes back a value that was added; false if it cannot (`do_numeric_discard`).
    fn take_back(&mut self, x: Numeric) -> bool {
        if self.nan {
            return false;
        }
        self.widest -= i64::from(x.scale == self.scale);
        if self.widest == 0 && self.scale > 0 {
            return false;
        }
        let Ok((m, square)) = self.squared(x) else {
            return false;
        };
        let Some(sum) = self.sum.checked_sub(m) else {
            return false;
        };
        let (low, borrow) = self.squares.0.overflowing_sub(square.0);
        let high = self.squares.1 - square.1 - u128::from(borrow);
        (self.n, self.sum, self.squares) = (self.n - 1, sum, (low, high));
        true
    }

    /// Both sums at a larger scale.
    #[cold]
    fn rescale(&mut self, scale: u16) -> Result<()> {
        let up = u32::from(scale - self.scale);
        if self.sum != 0 {
            let sum = pow10(up)?.checked_mul(self.sum);
            self.sum = sum.ok_or_else(overflow)?;
        }
        let squares = Wide::from(self.squares).checked_mul_ten(2 * up);
        let halves = squares.and_then(Wide::to_halves);
        self.squares = halves.ok_or_else(overflow)?;
        self.scale = scale;
        Ok(())
    }

    fn result(&self, k: Kind) -> Result<Option<Numeric>> {
        if self.nan {
            let some = self.n > i64::from(k.sample);
            return Ok(some.then_some(Numeric::NAN));
        }
        let sum = Wide::square(self.sum.unsigned_abs());
        result(self.n, &sum, &self.squares.into(), self.scale, k)
    }
}

/// `numeric_stddev_internal`: `(n * squares - sum²) / (n * n)`, or over
/// `n * (n - 1)`, and its root; the sums have `scale` digits after the
/// point, their squares twice as many.
fn result(n: i64, sum2: &Wide, squares: &Wide, scale: u16, k: Kind) -> Result<Option<Numeric>> {
    if n <= i64::from(k.sample) {
        return Ok(None);
    }
    let n = n as u64;
    let times = squares.checked_mul(n).ok_or_else(overflow)?;
    let top = match times.checked_sub(sum2) {
        Some(t) if !t.is_zero() => t,
        _ => return Ok(Some(Numeric::from_i64(0))),
    };
    let scale = 2 * i32::from(scale);
    let other = if k.sample { n - 1 } else { n };
    let digits = div_scale_of(
        leading(top, scale),
        (u128::from(n) * u128::from(other), 0),
        scale,
    );
    // Twice the quotient, so that its last bit says how to round.
    let twice = top.checked_mul(2).ok_or_else(overflow)?;
    let shifted = match digits - scale {
        up @ 0.. => twice.checked_mul_ten(up as u32).ok_or_else(overflow)?,
        down => twice.div_ten(down.unsigned_abs()),
    };
    let quotient = shifted.div(n).div(other);
    let mut value = quotient
        .checked_add(&Wide::from(1))
        .ok_or_else(overflow)?
        .div(2);
    if k.root {
        // The root of `value / 10^digits`, to as many digits.
        let up = value.checked_mul_ten(digits as u32).ok_or_else(overflow)?;
        value = Wide::from(up.sqrt().ok_or_else(overflow)?);
    }
    let mantissa = value.to_u128().and_then(|v| i128::try_from(v).ok());
    let largest = pow10(38)?;
    Ok(Some(Numeric {
        mantissa: mantissa.filter(|m| *m < largest).ok_or_else(overflow)?,
        scale: digits as u16,
    }))
}

/// `v / 10^scale` with its last digits dropped, four at a time, until it
/// fits `u128`: its first digits and where they are stay the same.
fn leading(mut v: Wide, mut scale: i32) -> (u128, i32) {
    loop {
        // Room for the digits `div_scale_of` moves the point by.
        match v.to_u128() {
            Some(m) if v.bits() < 117 => return (m, scale),
            _ => {
                v = v.div_ten(16);
                scale -= 16;
            }
        }
    }
}
