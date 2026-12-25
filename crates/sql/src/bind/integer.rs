//! Integer literals.

/// Postgres 16+'s integer literal forms (`pg_strtoint64_safe`): decimal, `0x`, `0o`, `0b`,
/// with `_` between digits; `None` when it does not fit `int8` or is not an integer.
pub(crate) fn parse_int8(s: &str) -> Option<i64> {
    let (neg, body) = match s.strip_prefix('-') {
        Some(b) => (true, b),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let (radix, digits) = match body.get(..2) {
        Some("0x" | "0X") => (16, &body[2..]),
        Some("0o" | "0O") => (8, &body[2..]),
        Some("0b" | "0B") => (2, &body[2..]),
        _ => (10, body),
    };
    if digits.is_empty()
        || digits.starts_with('_')
        || digits.ends_with('_')
        || digits.contains("__")
    {
        return None;
    }
    let mut v: i128 = 0;
    for c in digits.chars().filter(|c| *c != '_') {
        v = v * radix + i128::from(c.to_digit(radix as u32)?);
        if v > i128::from(i64::MAX) + 1 {
            return None;
        }
    }
    let v = if neg { -v } else { v };
    i64::try_from(v).ok()
}

#[cfg(test)]
mod tests {
    use super::parse_int8;

    #[test]
    fn integer_literals_as_postgres_reads_them() {
        assert_eq!(parse_int8("2147483648"), Some(2_147_483_648));
        assert_eq!(parse_int8("-9223372036854775808"), Some(i64::MIN));
        assert_eq!(parse_int8("9223372036854775808"), None);
        assert_eq!(parse_int8("0x10"), Some(16));
        assert_eq!(parse_int8("0o17"), Some(15));
        assert_eq!(parse_int8("0b101"), Some(5));
        assert_eq!(parse_int8("1_000_000"), Some(1_000_000));
        assert_eq!(parse_int8("1.5"), None);
        assert_eq!(parse_int8("1__0"), None);
        assert_eq!(parse_int8("_1"), None);
        assert_eq!(parse_int8(""), None);
    }
}
