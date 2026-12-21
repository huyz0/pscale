//! `float8out` with Postgres's default `extra_float_digits = 1`: the shortest
//! decimal that reads back to the same double (Ryu in Postgres, Rust's own
//! shortest formatting here), laid out as Postgres lays it out: fixed point
//! when the decimal exponent is in [-4, 15), otherwise `d.ddde+XX` with at
//! least two exponent digits; `NaN`, `Infinity`, `-Infinity` and `-0`.

use std::fmt::Write;

/// The longest text one double formats to.
pub const MAX_LEN: usize = 32;

struct Stack {
    buf: [u8; MAX_LEN],
    len: usize,
}

impl Write for Stack {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let end = self.len + s.len();
        self.buf
            .get_mut(self.len..end)
            .ok_or(std::fmt::Error)?
            .copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// Formats `v` into `out`, returning the length written.
pub fn format(v: f64, out: &mut [u8; MAX_LEN]) -> usize {
    let special: &[u8] = if v.is_nan() {
        b"NaN"
    } else if v == f64::INFINITY {
        b"Infinity"
    } else if v == f64::NEG_INFINITY {
        b"-Infinity"
    } else {
        b""
    };
    if !special.is_empty() {
        out[..special.len()].copy_from_slice(special);
        return special.len();
    }
    // Shortest round-trip digits and the exponent of the first, as `1.2345e-6`.
    let mut sci = Stack {
        buf: [0; MAX_LEN],
        len: 0,
    };
    let _ = write!(sci, "{v:e}");
    let sci = &sci.buf[..sci.len];
    let negative = sci[0] == b'-';
    let body = &sci[usize::from(negative)..];
    let e_at = body.iter().position(|&b| b == b'e').unwrap_or(body.len());
    let mut digits = [0u8; 20];
    let mut nd = 0;
    for &b in &body[..e_at] {
        if b != b'.' {
            digits[nd] = b;
            nd += 1;
        }
    }
    let digits = &digits[..nd];
    let exp: i32 = std::str::from_utf8(&body[e_at + 1..])
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let mut n = 0;
    let mut put = |bytes: &[u8]| {
        out[n..n + bytes.len()].copy_from_slice(bytes);
        n += bytes.len();
    };
    if negative {
        put(b"-");
    }
    if (-4..15).contains(&exp) {
        if exp < 0 {
            put(b"0.");
            for _ in 0..(-exp - 1) {
                put(b"0");
            }
            put(digits);
        } else {
            let whole = exp as usize + 1;
            if digits.len() <= whole {
                put(digits);
                for _ in digits.len()..whole {
                    put(b"0");
                }
            } else {
                put(&digits[..whole]);
                put(b".");
                put(&digits[whole..]);
            }
        }
    } else {
        put(&digits[..1]);
        if digits.len() > 1 {
            put(b".");
            put(&digits[1..]);
        }
        put(if exp < 0 { b"e-" } else { b"e+" });
        let e = exp.unsigned_abs();
        if e < 10 {
            put(b"0");
        }
        let mut eb = [0u8; 20];
        let at = crate::rows::digits(u64::from(e), &mut eb);
        put(&eb[at..]);
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(v: f64) -> String {
        let mut b = [0u8; MAX_LEN];
        let n = format(v, &mut b);
        String::from_utf8(b[..n].to_vec()).unwrap()
    }

    #[test]
    fn lays_out_as_float8out_does() {
        // Expected strings are Postgres 17's `SELECT x::float8` output.
        let cases = [
            (0.0, "0"),
            (-0.0, "-0"),
            (1.0, "1"),
            (-1.5, "-1.5"),
            (100.0, "100"),
            (0.1, "0.1"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (1.0 / 3.0, "0.3333333333333333"),
            (123_456_789_012_345.0, "123456789012345"),
            (1e15, "1e+15"),
            (1.5e300, "1.5e+300"),
            (-2.5e-300, "-2.5e-300"),
            (f64::MAX, "1.7976931348623157e+308"),
            (f64::MIN_POSITIVE, "2.2250738585072014e-308"),
            (5e-324, "5e-324"),
            (f64::NAN, "NaN"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
        ];
        for (v, want) in cases {
            assert_eq!(f(v), want, "{v:e}");
        }
    }

    #[test]
    fn reads_back_to_the_same_double() {
        let mut x = 0x1234_5678_9abc_def0u64;
        for _ in 0..10_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let v = f64::from_bits(x);
            if v.is_finite() {
                let s = f(v);
                assert_eq!(s.parse::<f64>().unwrap().to_bits(), v.to_bits(), "{s}");
            }
        }
    }
}
