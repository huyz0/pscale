//! Transition functions the states share.

use crate::error::Result;
use crate::expr::Regr;
use crate::scalar::ops;

/// `float8_accum`: Youngs-Cramer, raising `22003` only where finite
/// inputs give an infinite result.
pub(super) fn float8_accum(n: &mut f64, sx: &mut f64, sxx: &mut f64, x: f64) -> Result<()> {
    let (n0, sx0) = (*n, *sx);
    *n += 1.0;
    *sx += x;
    if n0 > 0.0 {
        let tmp = x * *n - *sx;
        *sxx += tmp * tmp / (*n * n0);
        if sx.is_infinite() || sxx.is_infinite() {
            if !sx0.is_infinite() && !x.is_infinite() {
                return Err(ops::float_overflow());
            }
            *sxx = f64::NAN;
        }
    } else if x.is_nan() || x.is_infinite() {
        *sxx = f64::NAN;
    }
    Ok(())
}

/// `float8_regr_accum`'s state: `Sxx`, `Syy` and `Sxy` are sums of
/// products of differences from the means.
#[derive(Clone, Copy, Default)]
pub(super) struct Regression {
    n: f64,
    sx: f64,
    sxx: f64,
    sy: f64,
    syy: f64,
    sxy: f64,
}

impl Regression {
    /// Adds a pair: Postgres's functions take `y` first.
    pub(super) fn add(&mut self, y: f64, x: f64) -> Result<()> {
        let old = *self;
        self.n += 1.0;
        self.sx += x;
        self.sy += y;
        if old.n > 0.0 {
            let dx = x * self.n - self.sx;
            let dy = y * self.n - self.sy;
            let scale = 1.0 / (self.n * old.n);
            self.sxx += dx * dx * scale;
            self.syy += dy * dy * scale;
            self.sxy += dx * dy * scale;
            let all = [self.sx, self.sxx, self.sy, self.syy, self.sxy];
            if all.iter().any(|v| v.is_infinite()) {
                self.overflowed(&old, y, x)?;
            }
        } else {
            if !x.is_finite() {
                (self.sxx, self.sxy) = (f64::NAN, f64::NAN);
            }
            if !y.is_finite() {
                (self.syy, self.sxy) = (f64::NAN, f64::NAN);
            }
        }
        Ok(())
    }

    /// A sum is infinite: `22003` if finite values made it so, else what
    /// depends on the infinite ones is `NaN`.
    #[cold]
    fn overflowed(&mut self, old: &Regression, y: f64, x: f64) -> Result<()> {
        let finite_x = !old.sx.is_infinite() && !x.is_infinite();
        let finite_y = !old.sy.is_infinite() && !y.is_infinite();
        if ((self.sx.is_infinite() || self.sxx.is_infinite()) && finite_x)
            || ((self.sy.is_infinite() || self.syy.is_infinite()) && finite_y)
            || (self.sxy.is_infinite() && finite_x && finite_y)
        {
            return Err(ops::float_overflow());
        }
        for v in [&mut self.sxx, &mut self.syy, &mut self.sxy] {
            if v.is_infinite() {
                *v = f64::NAN;
            }
        }
        Ok(())
    }

    /// Counts a pair without its values.
    pub(super) fn count_one(&mut self) {
        self.n += 1.0;
    }

    pub(super) fn count(&self) -> i64 {
        self.n as i64
    }

    /// `float8_regr_slope` and the others; `None` is null.
    pub(super) fn result(&self, f: Regr) -> Option<f64> {
        let Regression {
            n,
            sx,
            sxx,
            sy,
            syy,
            sxy,
        } = *self;
        if n < 1.0 {
            return None;
        }
        match f {
            Regr::Count => Some(n),
            Regr::AvgX => Some(sx / n),
            Regr::AvgY => Some(sy / n),
            Regr::Sxx => Some(sxx),
            Regr::Syy => Some(syy),
            Regr::Sxy => Some(sxy),
            Regr::CovarPop => Some(sxy / n),
            Regr::CovarSamp => (n >= 2.0).then(|| sxy / (n - 1.0)),
            Regr::Corr => (sxx != 0.0 && syy != 0.0).then(|| sxy / (sxx * syy).sqrt()),
            Regr::R2 if sxx == 0.0 => None,
            Regr::R2 if syy == 0.0 => Some(1.0),
            Regr::R2 => Some((sxy * sxy) / (sxx * syy)),
            Regr::Slope => (sxx != 0.0).then(|| sxy / sxx),
            Regr::Intercept => (sxx != 0.0).then(|| (sy - sx * sxy / sxx) / n),
        }
    }
}
