//! The error function and what it leaves of 1, by the rational
//! approximations of Sun's fdlibm (`s_erf.c`), which glibc has as well.
//!
//! Copyright (C) 1993 by Sun Microsystems, Inc. All rights reserved.
//! Developed at SunPro, a Sun Microsystems, Inc. business. Permission to
//! use, copy, modify, and distribute this software is freely granted,
//! provided that this notice is preserved.

use super::kernel::Float8;
use super::table;

table! {
    6219 "erf" (x: Float8) -> Float8 = Ok(erf(x));
    6220 "erfc" (x: Float8) -> Float8 = Ok(erfc(x));
}

/// `erf(1)`, to the bits of a `float4`.
const AT_ONE: f64 = 0.845_062_911_510_467_5;
/// Eight times `2 / sqrt(pi) - 1`.
const SLOPE: f64 = 1.027_033_336_764_100_7;
/// `erf(x) / x - 1` up to 0.84375, in `x^2`, over
const NEAR: [f64; 5] = [
    0.128_379_167_095_512_56,
    -0.325_042_107_247_001_5,
    -0.028_481_749_575_598_51,
    -0.005_770_270_296_489_442,
    -2.376_301_665_665_016_3e-05,
];
/// this.
const NEAR_UNDER: [f64; 6] = [
    1.0,
    0.397_917_223_959_155_35,
    0.065_022_249_988_767_3,
    0.005_081_306_281_875_766,
    0.000_132_494_738_004_321_64,
    -3.960_228_278_775_368e-06,
];
/// `erf(x) - erf(1)` up to 1.25, in `x - 1`, over
const ONE: [f64; 7] = [
    -0.002_362_118_560_752_659_4,
    0.414_856_118_683_748_33,
    -0.372_207_876_035_701_3,
    0.318_346_619_901_161_75,
    -0.110_894_694_282_396_68,
    0.035_478_304_325_618_236,
    -0.002_166_375_594_868_791,
];
/// this.
const ONE_UNDER: [f64; 7] = [
    1.0,
    0.106_420_880_400_844_23,
    0.540_397_917_702_171,
    0.071_828_654_414_196_27,
    0.126_171_219_808_761_64,
    0.013_637_083_912_029_05,
    0.011_984_499_846_799_107,
];
/// The exponent of what is left of 1, up to `1 / 0.35`, in `1 / x^2`, over
const MIDDLE: [f64; 8] = [
    -0.009_864_944_034_847_148,
    -0.693_858_572_707_181_8,
    -10.558_626_225_323_291,
    -62.375_332_450_326_006,
    -162.396_669_462_573_47,
    -184.605_092_906_711_04,
    -81.287_435_506_306_6,
    -9.814_329_344_169_145,
];
/// this.
const MIDDLE_UNDER: [f64; 9] = [
    1.0,
    19.651_271_667_439_257,
    137.657_754_143_519_04,
    434.565_877_475_229_23,
    645.387_271_733_267_9,
    429.008_140_027_567_83,
    108.635_005_541_779_44,
    6.570_249_770_319_282,
    -0.060_424_415_214_858_1,
];
/// The same for what is larger, over
const FAR: [f64; 7] = [
    -0.009_864_942_924_700_1,
    -0.799_283_237_680_523,
    -17.757_954_917_754_752,
    -160.636_384_855_821_92,
    -637.566_443_368_389_6,
    -1_025.095_131_611_077_2,
    -483.519_191_608_651_4,
];
/// this.
const FAR_UNDER: [f64; 8] = [
    1.0,
    30.338_060_743_482_46,
    325.792_512_996_573_9,
    1_536.729_586_084_437,
    3_199.858_219_508_595_5,
    2_553.050_406_433_164_4,
    474.528_541_206_955_37,
    -22.440_952_446_585_82,
];

fn polynomial(x: f64, c: &[f64]) -> f64 {
    c.iter().rev().fold(0.0, |sum, c| c + x * sum)
}

/// `1 - erf(x)` for an `x` from 0.84375 to 28.
fn rest(x: f64) -> f64 {
    if x < 1.25 {
        let s = x - 1.0;
        return 1.0 - AT_ONE - polynomial(s, &ONE) / polynomial(s, &ONE_UNDER);
    }
    let s = 1.0 / (x * x);
    let ratio = if x < 1.0 / 0.35 {
        polynomial(s, &MIDDLE) / polynomial(s, &MIDDLE_UNDER)
    } else {
        polynomial(s, &FAR) / polynomial(s, &FAR_UNDER)
    };
    // `x` to 21 bits has an exact square; what that leaves off is small.
    let z = f64::from_bits(x.to_bits() >> 32 << 32);
    (-z * z - 0.5625).exp() * ((z - x) * (z + x) + ratio).exp() / x
}

/// `erf(x) / x - 1` for an `x` up to 0.84375.
fn near(x: f64) -> f64 {
    let z = x * x;
    polynomial(z, &NEAR) / polynomial(z, &NEAR_UNDER)
}

fn erf(x: f64) -> f64 {
    match x.abs() {
        // Without a step that is too small for a double.
        a if a < f64::EPSILON / 16.0 => 0.125 * (8.0 * x + SLOPE * x),
        a if a < 0.84375 => x + x * near(x),
        a if a < 6.0 => (1.0 - rest(a)).copysign(x),
        a if a >= 6.0 => 1f64.copysign(x),
        _ => x,
    }
}

fn erfc(x: f64) -> f64 {
    match x.abs() {
        a if a < 0.84375 => {
            if x < 0.25 {
                1.0 - (x + x * near(x))
            } else {
                0.5 - (x - 0.5 + x * near(x))
            }
        }
        a if a < 28.0 && x < 0.0 => 2.0 - rest(a),
        a if a < 28.0 => rest(a),
        _ if x < 0.0 => 2.0,
        a if a >= 28.0 => 0.0,
        _ => x,
    }
}
