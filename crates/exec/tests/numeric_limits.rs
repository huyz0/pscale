//! Numeric results past the executor's 38 digits (OQ-53), where Postgres,
//! having no such limit, cannot be the oracle.

/// A quotient one digit past the 38-digit numeric (OQ-53) is `22003`,
/// even where the last long-division step would pass `u128::MAX`.
/// Postgres has no such limit, so no recorded answer can pin this.
#[test]
fn numeric_quotient_past_38_digits_overflows() {
    use pscale_exec::scalar::numeric::{div, parse};
    let a = parse("23819765684465692442436222520223774802").expect("parses");
    let b = parse("0.07").expect("parses");
    let err = div(a, b).expect_err("39-digit quotient");
    assert_eq!(err.state.code(), "22003", "{err:?}");
}
