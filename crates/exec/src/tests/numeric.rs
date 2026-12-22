//! Numeric arithmetic at its edges against answers taken from Postgres
//! 17.12: products past the largest scale, division scales, typmods and
//! the order of the special values.

use std::cmp::Ordering::{Equal, Greater, Less};

use crate::error::SqlState;
use crate::scalar::numeric::{apply_typmod, cmp, div, mul};
use crate::types::Numeric;

/// `digits` × 10^-`scale`.
fn n(mantissa: i128, scale: u16) -> Numeric {
    Numeric { mantissa, scale }
}

/// A decimal literal such as `-12.5`.
fn lit(s: &str) -> Numeric {
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    let mantissa: i128 = format!("{int}{frac}").parse().unwrap();
    n(mantissa, frac.len() as u16)
}

/// Products whose scale passes 16383 are rounded to it, half away from
/// zero; past 38 more digits nothing is left.
#[test]
fn products_past_the_largest_scale_round_to_it() {
    let cases = [
        // '123456789012345678901234567890e-8200' * '1e-8190'
        (
            n(123_456_789_012_345_678_901_234_567_890, 8200),
            n(1, 8190),
            12_345_678_901_234_567_890_123,
        ),
        // A negative half rounds away from zero.
        (
            n(-12_345_678_901_234_567_890_125_000_000, 8200),
            n(1, 8190),
            -1_234_567_890_123_456_789_013,
        ),
        // '1e-9000' * '1e-9000'
        (n(1, 9000), n(1, 9000), 0),
        // 38 digits past it: 6e37 rounds up to one unit, 4e37 to none.
        (n(6 * 10i128.pow(37), 8000), n(1, 8421), 1),
        (n(4 * 10i128.pow(37), 8000), n(1, 8421), 0),
    ];
    for (a, b, want) in cases {
        assert_eq!(mul(a, b).unwrap(), n(want, 16383), "{a:?} * {b:?}");
    }
}

/// `select_div_scale`: at least 16 significant digits, at least either
/// input's scale.
#[test]
fn quotients_take_postgres_scale() {
    let cases = [
        ("1", "3", "0.33333333333333333333"),
        ("10000", "3", "3333.3333333333333333"),
        ("12345.678", "0.0007", "17636682.857142857143"),
        ("0.00012345", "98765.4321", "0.0000000012499312499843758594"),
        ("99999", "0.0001", "999990000.00000000"),
        ("7", "123456789.123", "0.000000056700000459479794"),
        ("-5", "-0.00002", "250000.000000000000"),
        // First digit groups that tie only when truncated: 1000 and 1000.
        ("0.1", "0.10005", "0.99950024987506246877"),
        (
            "123456789012345678901234567890",
            "7",
            "17636684144620811271604938270",
        ),
        (
            "2",
            "123456789012345678",
            "0.000000000000000016200000145800001445",
        ),
    ];
    for (a, b, want) in cases {
        assert_eq!(div(lit(a), lit(b)).unwrap().to_string(), want, "{a} / {b}");
    }
}

/// A dividend with more fractional digits than the result's scale, which
/// is clamped to 1000, is rounded at that scale; past `u128` it is 0.
#[test]
fn quotients_of_tiny_dividends_round_at_the_display_scale() {
    let nines = 99_999_999_999_999_999_999_999_999_999_999_999_999;
    let cases = [
        // '1e-2000' / 1, '15e-1001' / 1, '15e-1001' / -0.5 and '5e-1001' / 1
        (n(1, 2000), n(1, 0), 0),
        (n(15, 1001), n(1, 0), 2),
        (n(15, 1001), n(-5, 1), -3),
        (n(-15, 1001), n(1, 0), -2),
        (n(5, 1001), n(1, 0), 1),
        // '149e-1003' / 1 and 38 nines e-1037 / 1 and / -1
        (n(149, 1003), n(1, 0), 0),
        (n(nines, 1037), n(1, 0), 10),
        (n(nines, 1037), n(-1, 0), -10),
        // 38 nines e-1039 / 0.5, and e-16383 / 3
        (n(nines, 1039), n(5, 1), 0),
        (n(nines, 16383), n(3, 0), 0),
        // 49999... e-1038 / 1: just under a half
        (n(nines / 2, 1038), n(1, 0), 0),
    ];
    for (a, b, want) in cases {
        let q = div(a, b).unwrap();
        assert_eq!((q.mantissa, q.scale), (want, 1000), "{a:?} / {b:?}");
    }
}

/// `numeric(3, 6)` holds what is below 0.001, and a value too long for the
/// scale is a field overflow.
#[test]
fn a_scale_past_the_precision_leaves_zeros_first() {
    assert_eq!(apply_typmod(n(999, 6), 3, 6).unwrap(), n(999, 6));
    assert_eq!(apply_typmod(n(-99_949, 8), 3, 6).unwrap(), n(-999, 6));
    let detail = |x, p, s| {
        let e = apply_typmod(x, p, s).unwrap_err();
        assert_eq!(e.message, "numeric field overflow");
        e.detail.unwrap()
    };
    assert!(detail(n(9_995, 7), 3, 6).ends_with("less than 10^-3."));
    assert!(detail(n(1, 0), 3, 3).ends_with("less than 1."));
    assert!(detail(n(10i128.pow(30), 0), 38, 20).ends_with("less than 10^18."));
}

/// `numeric(38, s)` is the widest the executor holds; wider or a negative
/// scale is refused with `0A000`.
#[test]
fn typmods_past_38_digits_are_refused() {
    let x = lit("12.5");
    assert_eq!(apply_typmod(x, 38, 0).unwrap(), n(13, 0));
    for (p, s) in [(39, 0), (10, -1)] {
        assert_eq!(
            apply_typmod(x, p, s).unwrap_err().state,
            SqlState::FeatureNotSupported,
            "numeric({p},{s})"
        );
    }
}

/// `-Infinity` < every number < `Infinity` < `NaN`, whatever the number's
/// mantissa (a finite -1 or 1 is no infinity).
#[test]
fn special_values_order_around_every_number() {
    let inf = n(1, Numeric::SPECIAL);
    let ninf = n(-1, Numeric::SPECIAL);
    for x in [n(-1, 0), n(1, 0), n(0, 0), lit("-99.5")] {
        assert_eq!(cmp(ninf, x), Less, "{x:?}");
        assert_eq!(cmp(x, inf), Less, "{x:?}");
        assert_eq!(cmp(Numeric::NAN, x), Greater, "{x:?}");
        assert_eq!(cmp(x, x), Equal);
    }
    assert_eq!(cmp(inf, Numeric::NAN), Less);
    assert_eq!(cmp(ninf, inf), Less);
}

/// Text input, Postgres 17.12: a zero's scale after its exponent counts
/// digits, not underscores; hex and binary with underscores; the widest
/// value the executor holds is 38 nines, one more is 22003 (Postgres
/// takes it: numeric past 38 digits is the documented difference).
#[test]
fn numeric_text_input_scales_and_limits() {
    use crate::scalar::numeric::parse;
    for (s, want) in [
        ("0.00_0e1", "0.00"),
        ("0.000e2", "0.0"),
        ("0.0000e2", "0.00"),
        ("0e5", "0"),
        ("0x_ff", "255"),
        ("0b1_01", "5"),
        (
            "0x4B3B4CA85A86C47A098A223FFFFFFFFF",
            "99999999999999999999999999999999999999",
        ),
    ] {
        assert_eq!(parse(s).unwrap().to_string(), want, "{s}");
    }
    assert_eq!(
        parse("0x4B3B4CA85A86C47A098A224000000000")
            .unwrap_err()
            .state,
        SqlState::NumericValueOutOfRange
    );
}
