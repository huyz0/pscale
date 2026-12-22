//! Transition functions the states share.

use crate::error::Result;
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
