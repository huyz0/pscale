//! The functions of `cash.c`.

use super::kernel::{Arg, Float4, Float8, Int2, Int4, Int8, Num, Out, Ret, Text};
use super::table;
use crate::batch::{Column, Values};
use crate::error::Result;
use crate::expr::BinaryOp::{Div, Mul};
use crate::scalar::money::{div, float, of_int, of_numeric, out_of_range, to_numeric, words};
use crate::types::{Datum, TypeKind};

/// `money` arguments and results, in cents.
pub(super) struct Money;

impl Arg for Money {
    const KIND: TypeKind = TypeKind::Money;
    type Ref<'a> = i64;
    type Rows<'a> = &'a [i64];
    fn rows(c: &Column) -> &[i64] {
        Int8::rows(c)
    }
    #[inline]
    fn at<'a: 'a>(rows: &'a [i64], i: usize) -> i64 {
        rows[i]
    }
    fn of(d: &Datum) -> i64 {
        match d {
            Datum::Word(_, v) => *v,
            _ => unreachable!("{d:?} is of another type"),
        }
    }
}

impl Ret for Money {
    type Item = i64;
    fn values(v: Vec<i64>) -> Values {
        Values::I64(v)
    }
    fn datum(v: i64) -> Datum {
        Datum::Word(TypeKind::Money, v)
    }
}

table! {
    3822 "cash_div_cash" (a: Money, b: Money) -> Float8 = ratio(a, b);
    847 "cash_div_flt4" (a: Money, f: Float4) -> Money = float(Div, a, f.into());
    897 "cash_div_flt8" (a: Money, f: Float8) -> Money = float(Div, a, f);
    867 "cash_div_int2" (a: Money, n: Int2) -> Money = div(a, n.into());
    865 "cash_div_int4" (a: Money, n: Int4) -> Money = div(a, n.into());
    3345 "cash_div_int8" (a: Money, n: Int8) -> Money = div(a, n);
    895 "cash_mi" (a: Money, b: Money) -> Money = a.checked_sub(b).ok_or_else(out_of_range);
    846 "cash_mul_flt4" (a: Money, f: Float4) -> Money = float(Mul, a, f.into());
    896 "cash_mul_flt8" (a: Money, f: Float8) -> Money = float(Mul, a, f);
    866 "cash_mul_int2" (a: Money, n: Int2) -> Money = times(a, n.into());
    864 "cash_mul_int4" (a: Money, n: Int4) -> Money = times(a, n.into());
    3344 "cash_mul_int8" (a: Money, n: Int8) -> Money = times(a, n);
    894 "cash_pl" (a: Money, b: Money) -> Money = a.checked_add(b).ok_or_else(out_of_range);
    935 "cash_words" (a: Money) -> Text |out| = spell(a, out);
    898 "cashlarger" (a: Money, b: Money) -> Money = Ok(a.max(b));
    899 "cashsmaller" (a: Money, b: Money) -> Money = Ok(a.min(b));
    848 "flt4_mul_cash" (f: Float4, a: Money) -> Money = float(Mul, a, f.into());
    919 "flt8_mul_cash" (f: Float8, a: Money) -> Money = float(Mul, a, f);
    863 "int2_mul_cash" (n: Int2, a: Money) -> Money = times(a, n.into());
    862 "int4_mul_cash" (n: Int4, a: Money) -> Money = times(a, n.into());
    3399 "int8_mul_cash" (n: Int8, a: Money) -> Money = times(a, n);
    3812 "money" (n: Int8) -> Money = of_int(n);
    3811 "money" (n: Int4) -> Money = of_int(n.into());
    3824 "money" (n: Num) -> Money = of_numeric(n);
    3823 "numeric" (a: Money) -> Num = Ok(to_numeric(a));
}

fn spell(a: i64, out: &mut Out<'_>) -> Result<()> {
    let mut text = std::mem::take(&mut out.scratch);
    text.clear();
    words(a, &mut text);
    out.put(text.as_bytes())?;
    out.scratch = text;
    Ok(())
}

fn times(a: i64, n: i64) -> Result<i64> {
    a.checked_mul(n).ok_or_else(out_of_range)
}

fn ratio(a: i64, b: i64) -> Result<f64> {
    match b {
        0 => Err(crate::scalar::ops::division_by_zero()),
        b => Ok(a as f64 / b as f64),
    }
}

/// The function that casts to or from `money`.
pub(super) fn cast(from: TypeKind, to: TypeKind) -> Option<u32> {
    match (from, to) {
        (TypeKind::Money, TypeKind::Numeric) => Some(3823),
        (TypeKind::Numeric, TypeKind::Money) => Some(3824),
        (TypeKind::Int4, TypeKind::Money) => Some(3811),
        (TypeKind::Int8, TypeKind::Money) => Some(3812),
        _ => None,
    }
}
