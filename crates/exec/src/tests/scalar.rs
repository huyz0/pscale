//! Scalar conversions and operators against answers taken from Postgres 17,
//! for the cases the differential fuzzer found.

use crate::error::SqlState;
use crate::expr::{BinaryOp, Expr};
use crate::scalar::numeric;
use crate::scalar::ops::like;
use crate::scalar::text::{format_float8, parse_float8, parse_int};
use crate::types::{Datum, Field, Numeric, SqlType, TypeKind};

fn state<T: std::fmt::Debug>(r: crate::error::Result<T>) -> SqlState {
    r.expect_err("an error").state
}

/// `SELECT x::float8` printed by Postgres 17: Ryu breaks an exact tie
/// between two shortest candidates toward the even digit.
#[test]
fn float8_output_breaks_ties_to_even() {
    for (v, pg) in [
        (68_719_476_735.992_19, "68719476735.99219"),
        (137_438_953_471.984_38, "137438953471.98438"),
        (274_877_906_943.984_38, "274877906943.98438"),
        (274_877_906_943.953_13, "274877906943.95312"),
        (0.1, "0.1"),
        (-1.5e-7, "-1.5e-07"),
        // Both ...003 and ...002 read back, but the exact value is
        // ...0032, no tie: the nearer stays.
        (2.860_631_690_591_000_3e17, "2.8606316905910003e+17"),
    ] {
        let mut s = String::new();
        format_float8(v, 1, &mut s);
        assert_eq!(s, pg, "{v:e}");
    }
}

/// MatchText raises the trailing-escape error only when matching reaches
/// it: `'abc' LIKE 'x\'` and `'x' LIKE 'x\'` are false, `'abc' LIKE '%\'`
/// is an error.
#[test]
fn like_escape_error_is_lazy() {
    assert_eq!(like(b"abc", b"x\\", false), Ok(false));
    assert_eq!(like(b"x", b"x\\", false), Ok(false));
    assert_eq!(
        state(like(b"abc", b"%\\", false)),
        SqlState::InvalidEscapeSequence
    );
    assert_eq!(
        state(like(b"x", b"\\", false)),
        SqlState::InvalidEscapeSequence
    );
    assert_eq!(like(b"abc", b"A%c", true), Ok(true));
    assert_eq!(like(b"a%c", b"a\\%c", false), Ok(true));
    assert_eq!(like(b"abc", b"a\\%c", false), Ok(false));
    assert_eq!(like(b"ab", b"%_%_%", false), Ok(true));
    assert_eq!(like(b"a", b"%_%_%", false), Ok(false));
    assert_eq!(like("é1".as_bytes(), b"_1", false), Ok(true));
}

/// `pg_strtoint*`: digits are accumulated before trailing characters are
/// read, so an overflow wins over a syntax error.
#[test]
fn int_input_follows_pg_strtoint() {
    use TypeKind::{Int2, Int4, Int8};
    assert_eq!(
        state(parse_int("79752.1", Int2)),
        SqlState::NumericValueOutOfRange
    );
    assert_eq!(
        state(parse_int("1__0", Int4)),
        SqlState::InvalidTextRepresentation
    );
    assert_eq!(
        state(parse_int("_1", Int4)),
        SqlState::InvalidTextRepresentation
    );
    assert_eq!(
        state(parse_int("0x", Int4)),
        SqlState::InvalidTextRepresentation
    );
    assert_eq!(
        state(parse_int("9223372036854775808", Int8)),
        SqlState::NumericValueOutOfRange
    );
    assert_eq!(parse_int("0x_1F", Int4), Ok(31));
    assert_eq!(parse_int(" 12 ", Int2), Ok(12));
    assert_eq!(parse_int("-32768", Int2), Ok(-32768));
    assert_eq!(parse_int("-9223372036854775808", Int8), Ok(i64::MIN));
}

/// A cast through date_in or date_out is stable, so a constant one stays
/// for the executor and a CASE arm after it still raises at plan time.
#[test]
fn stable_casts_are_not_folded() {
    let d = Expr::lit(Datum::Date(0));
    let cast = Expr::Cast {
        arg: Box::new(d),
        to: SqlType::TEXT,
    };
    let folded = cast.fold(&[] as &[Field]).unwrap();
    assert!(matches!(folded, Expr::Cast { .. }), "{folded:?}");
    let null = Expr::Cast {
        arg: Box::new(Expr::null(SqlType::DATE)),
        to: SqlType::TEXT,
    };
    assert!(matches!(
        null.fold(&[]).unwrap(),
        Expr::Literal {
            value: Datum::Null,
            ..
        }
    ));
}

/// `INSERT INTO v(x varchar(2))`, answers recorded from Postgres 17.12:
/// an assignment cast refuses what `CAST` truncates, unless the excess
/// is spaces; the length counts characters, the check bytes after them.
#[test]
fn assignment_casts_refuse_what_cast_truncates() {
    use crate::scalar::eval::{Env, eval_row};
    let v2 = SqlType::varchar(2);
    let env = Env::default();
    let run = |e: Expr| eval_row(&e, &[], &env);
    let text = |s: &str| Expr::lit(Datum::Text(s.into()));
    let ok = |e: Expr, want: &str| assert_eq!(run(e).unwrap(), Datum::Text(want.into()));
    ok(text("abc").cast(v2), "ab");
    ok(text("ab  ").assign_cast(v2), "ab");
    ok(text("a").assign_cast(v2), "a");
    ok(text("éé").assign_cast(v2), "éé");
    ok(Expr::lit(Datum::Int4(1)).assign_cast(v2), "1");
    ok(text("abc").assign_cast(SqlType::TEXT), "abc");
    for bad in [
        text("abc"),
        text("é é  "),
        text("éé  x"),
        Expr::lit(Datum::Int4(12345)),
    ] {
        let err = run(bad.assign_cast(v2)).unwrap_err();
        assert_eq!(err.state, SqlState::StringDataRightTruncation);
        assert_eq!(err.message, "value too long for type character varying(2)");
    }
    assert_eq!(
        run(Expr::null(SqlType::TEXT).assign_cast(v2)).unwrap(),
        Datum::Null
    );
    // Other targets coerce as `CAST` does.
    assert_eq!(
        run(text("12").assign_cast(SqlType::INT4)).unwrap(),
        Datum::Int4(12)
    );
    assert_eq!(
        state(run(text("x").assign_cast(SqlType::INT4))),
        SqlState::InvalidTextRepresentation
    );
    // Folding keeps the assignment form and its error.
    let e = text("abc").assign_cast(v2);
    assert_eq!(e.ty(&[]).unwrap(), v2);
    assert_eq!(state(e.fold(&[])), SqlState::StringDataRightTruncation);
    let lowered = text("ab ")
        .assign_cast(v2)
        .lower_in_lists()
        .fold(&[])
        .unwrap();
    assert_eq!(
        lowered,
        Expr::Literal {
            value: Datum::Text("ab".into()),
            ty: v2
        }
    );
}

/// `simplify_and_arguments` / `simplify_or_arguments`: an `AND` under an
/// `AND` (an `OR` under an `OR`) is flattened into its parent, and only
/// then; an `OR` under an `AND` stays whole.
#[test]
fn nested_boolean_arms_flatten_only_into_their_own_kind() {
    let input = super::plan::t().columns;
    let (b, k) = (Expr::col(4), || {
        Expr::col(1).binary(BinaryOp::Gt, Expr::lit(Datum::Int4(0)))
    });
    let and = Expr::And(vec![b.clone(), Expr::And(vec![k(), b.clone()])]);
    assert_eq!(
        and.fold(&input).unwrap(),
        Expr::And(vec![b.clone(), k(), b.clone()])
    );
    let or = Expr::Or(vec![b.clone(), Expr::Or(vec![k(), b.clone()])]);
    assert_eq!(
        or.fold(&input).unwrap(),
        Expr::Or(vec![b.clone(), k(), b.clone()])
    );
    let mixed = Expr::And(vec![b.clone(), Expr::Or(vec![k(), b.clone()])]);
    assert_eq!(mixed.fold(&input).unwrap(), mixed);
    let mixed = Expr::Or(vec![b.clone(), Expr::And(vec![k(), b.clone()])]);
    assert_eq!(mixed.fold(&input).unwrap(), mixed);
}

/// A `CASE` arm whose test folds false is dropped before its result is
/// folded, so `CASE 1 WHEN 2 THEN 1/0 END` is null, as on Postgres; an arm
/// that compares a column is kept, whichever side the constant is on.
#[test]
fn case_drops_constant_false_arms_unfolded_and_keeps_column_arms() {
    let input = super::plan::t().columns;
    let one = || Expr::lit(Datum::Int4(1));
    let boom = || one().binary(BinaryOp::Div, Expr::lit(Datum::Int4(0)));
    let dead = Expr::Case {
        operand: Some(Box::new(one())),
        whens: vec![(Expr::lit(Datum::Int4(2)), boom())],
        otherwise: None,
    };
    assert!(matches!(
        dead.fold(&input).unwrap(),
        Expr::Literal {
            value: Datum::Null,
            ..
        }
    ));
    let k = || Expr::col(1);
    for (operand, when) in [(one(), k()), (k(), one())] {
        let live = Expr::Case {
            operand: Some(Box::new(operand)),
            whens: vec![(when, one())],
            otherwise: None,
        };
        assert_eq!(live.fold(&input).unwrap(), live);
    }
}

/// A side whose digits do not fit at the other's scale is compared exactly. Postgres 17:
/// `SELECT 17014118346046923173168730371588410573 > 17014118346046923173168730371588410572.7`.
#[test]
fn numerics_that_share_no_scale_compare_exactly() {
    use std::cmp::Ordering::{Greater, Less};
    let n = |mantissa, scale| Numeric { mantissa, scale };
    let (whole, tenths) = (
        17_014_118_346_046_923_173_168_730_371_588_410_573,
        i128::MAX,
    );
    assert_eq!(numeric::cmp(n(whole, 0), n(tenths, 1)), Greater);
    assert_eq!(numeric::cmp(n(tenths, 1), n(whole, 0)), Less);
    assert_eq!(numeric::cmp(n(-whole, 0), n(-tenths, 1)), Less);
    assert_eq!(numeric::cmp(n(-tenths, 1), n(-whole, 0)), Greater);
    assert_eq!(numeric::cmp(n(-whole, 0), n(1, 38)), Less);
    assert_eq!(numeric::cmp(n(1, 38), n(-whole, 0)), Greater);
}

/// `_` takes one character, however many bytes it is: `é` is two, `€`
/// three, `😀` four.
#[test]
fn an_underscore_takes_one_multibyte_character() {
    for c in ["é", "€", "😀"] {
        assert_eq!(like(c.as_bytes(), b"_", false), Ok(true), "{c}");
        assert_eq!(
            like(format!("a{c}b").as_bytes(), b"a_b", false),
            Ok(true),
            "{c}"
        );
        assert_eq!(like(c.as_bytes(), b"__", false), Ok(false), "{c}");
    }
}

/// A `CASE` operand or `WHEN` value that is null never matches:
/// `CASE NULL::int WHEN NULL THEN 1 ELSE 2 END` and `CASE 1 WHEN NULL ...`
/// are 2 on Postgres 17.
#[test]
fn a_null_case_operand_or_when_never_matches() {
    use crate::scalar::eval::{Env, eval_row};
    let null = || Expr::null(SqlType::INT4);
    let one = || Expr::lit(Datum::Int4(1));
    for (operand, when) in [(null(), null()), (one(), null()), (null(), one())] {
        let e = Expr::Case {
            operand: Some(Box::new(operand)),
            whens: vec![(when, one())],
            otherwise: Some(Box::new(Expr::lit(Datum::Int4(2)))),
        };
        assert_eq!(eval_row(&e, &[], &Env::default()), Ok(Datum::Int4(2)));
    }
    let shown = format!("{:?}", crate::scalar::init::Init::Values(&[Datum::Int4(7)]));
    assert_eq!(shown, "Values([Int4(7)])");
}

#[test]
fn a_numeric_past_its_precision_says_what_fits() {
    let detail = |v: &str, p, s| {
        let n = crate::scalar::numeric::parse(v).expect(v);
        let e = crate::scalar::numeric::apply_typmod(n, p, s).expect_err(v);
        assert_eq!(
            (e.state.code(), &*e.message),
            ("22003", "numeric field overflow")
        );
        e.detail.expect("a detail")
    };
    assert_eq!(
        &*detail("12345.6", 6, 2),
        "A field with precision 6, scale 2 must round to an absolute value less than 10^4."
    );
    assert_eq!(
        &*detail("1", 2, 2),
        "A field with precision 2, scale 2 must round to an absolute value less than 1."
    );
    assert_eq!(
        &*detail("-Infinity", 6, 2),
        "A field with precision 6, scale 2 cannot hold an infinite value."
    );
}

/// `float8in` reads C's hexadecimal form, Postgres 17.12: an exponent
/// with either sign, and nothing with a bare `p`, a bare sign or two
/// signs before the `0x`; `float8out` writes two exponent digits at least.
#[test]
fn hex_floats_and_two_digit_exponents() {
    for (s, want) in [
        ("0x1p+3", 8.0),
        ("0x1.8p1", 3.0),
        ("0x1p-2", 0.25),
        ("-0x1p+3", -8.0),
    ] {
        assert_eq!(parse_float8(s).unwrap(), want, "{s}");
    }
    for s in ["0x1p", "0x1p+", "--0x10", "+-0x1p1"] {
        assert_eq!(
            state(parse_float8(s)),
            SqlState::InvalidTextRepresentation,
            "{s}"
        );
    }
    for (v, want) in [
        (1e-10, "1e-10"),
        (1e10, "10000000000"),
        (1.5e-100, "1.5e-100"),
    ] {
        let mut out = String::new();
        format_float8(v, 1, &mut out);
        assert_eq!(out, want);
    }
}

#[test]
fn timestamp_typmods_round_half_away_from_zero() {
    use crate::scalar::datetime::round_timestamp;
    // '2000-01-01 00:00:00.123456', '1999-12-31 23:59:59.987654' and
    // '1999-12-31 23:59:59.45' cast to timestamp(0) to timestamp(5) on
    // Postgres 17.12.
    let want = [
        [0, 0, -1_000_000],
        [100_000, 0, -600_000],
        [120_000, -10_000, -550_000],
        [123_000, -12_000, -550_000],
        [123_500, -12_300, -550_000],
        [123_460, -12_350, -550_000],
    ];
    for (p, want) in want.iter().enumerate() {
        let got = [123_456, -12_346, -550_000].map(|t| round_timestamp(t, p as i32).unwrap());
        assert_eq!(&got, want, "timestamp({p})");
    }
    assert_eq!(round_timestamp(-12_346, 6).unwrap(), -12_346);
    // `timestamp(t, -1)` is `t`.
    assert_eq!(round_timestamp(-12_346, -1).unwrap(), -12_346);
    let e = round_timestamp(0, 7).unwrap_err();
    assert_eq!(e.state, SqlState::InvalidParameterValue);
}

#[test]
fn a_date_past_the_timestamp_range_is_22008() {
    use crate::scalar::Style;
    use crate::scalar::datetime::{date_in, date_to_timestamp};
    // Postgres 17.12: '294276-12-31'::date::timestamp is midnight of that
    // day; '294277-01-01' is "date out of range for timestamp".
    let last = date_in(b"294276-12-31", <&Style>::default(), None).unwrap();
    assert_eq!(
        date_to_timestamp(last).unwrap(),
        i64::from(last) * 86_400_000_000
    );
    let e = date_to_timestamp(last + 1).unwrap_err();
    assert_eq!(e.state, SqlState::DatetimeFieldOverflow);
    assert_eq!(e.message, "date out of range for timestamp");
    let first = date_in(b"4714-11-24 BC", <&Style>::default(), None).unwrap();
    assert_eq!(
        date_to_timestamp(first).unwrap(),
        i64::from(first) * 86_400_000_000
    );
}

/// The row evaluator's casts within a date or timestamp type, which
/// constant folding runs: a timestamp to `timestamp(2)` is rounded as
/// `timestamp_scale` does, a date to `date` is itself.
#[test]
fn row_casts_within_datetime_types() {
    use crate::scalar::eval::Env;
    use crate::scalar::ops::cast;
    let env = Env::default();
    assert_eq!(
        cast(&Datum::Timestamp(-12_346), SqlType::timestamp(2), &env).unwrap(),
        Datum::Timestamp(-10_000)
    );
    assert_eq!(
        cast(&Datum::Timestamp(-12_346), SqlType::TIMESTAMP, &env).unwrap(),
        Datum::Timestamp(-12_346)
    );
    assert_eq!(
        cast(&Datum::Date(-3), SqlType::DATE, &env).unwrap(),
        Datum::Date(-3)
    );
}
