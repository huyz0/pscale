//! The `numeric` value type.

use std::fmt;

use crate::scalar::text::PAIRS;

/// A `numeric` value: `mantissa × 10^-scale`, or a special value (see
/// [`Numeric::SPECIAL`]). Covers 38 digits; Postgres's own numeric reaches
/// 131,072 (OQ-53).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Numeric {
    /// The digits as an integer; never `i128::MIN`, so it can be negated.
    pub mantissa: i128,
    /// Digits after the decimal point (`dscale`).
    pub scale: u16,
}

impl Numeric {
    /// The scale that marks a special value: `NaN` (mantissa 0),
    /// `Infinity` (1) or `-Infinity` (-1), which Postgres has since 14.
    pub const SPECIAL: u16 = u16::MAX;
    /// `'NaN'::numeric`.
    pub const NAN: Numeric = Numeric {
        mantissa: 0,
        scale: Numeric::SPECIAL,
    };
    /// `'Infinity'::numeric`.
    pub const INFINITY: Numeric = Numeric {
        mantissa: 1,
        scale: Numeric::SPECIAL,
    };
    /// `'-Infinity'::numeric`.
    pub const NEG_INFINITY: Numeric = Numeric {
        mantissa: -1,
        scale: Numeric::SPECIAL,
    };

    /// An integer value with scale 0.
    pub fn from_i64(v: i64) -> Numeric {
        Numeric {
            mantissa: i128::from(v),
            scale: 0,
        }
    }

    /// The value of these parts; none if no value has them.
    pub(crate) fn of_parts(mantissa: i128, scale: u16) -> Option<Numeric> {
        let special = scale == Numeric::SPECIAL && !(-1..=1).contains(&mantissa);
        (mantissa != i128::MIN && !special).then_some(Numeric { mantissa, scale })
    }

    /// Whether this is `NaN` or an infinity.
    pub fn is_special(self) -> bool {
        self.scale == Numeric::SPECIAL
    }

    /// Whether this is `NaN`.
    pub fn is_nan(self) -> bool {
        self == Numeric::NAN
    }
}

/// The longest text of a number of at most 38 digits behind the point: a sign, a zero or 39
/// digits, and the point.
pub(crate) const NUMERIC_LEN: usize = 41;

/// Writes `m` in decimal at the end of `buf`, with zeros in front to at least `least` digits, and
/// says where it starts.
#[inline]
fn digits(mut m: u128, least: usize, buf: &mut [u8; NUMERIC_LEN]) -> usize {
    // What a `u64` holds is divided without a call.
    const PART: u128 = 10u128.pow(18);
    let mut at = buf.len();
    let mut end = at;
    loop {
        let (more, mut part) = match u64::try_from(m) {
            Ok(m) => (0, m),
            Err(_) => (m / PART, (m % PART) as u64),
        };
        while part >= 10 {
            at -= 2;
            buf[at..at + 2].copy_from_slice(&PAIRS[(part % 100) as usize]);
            part /= 100;
        }
        if part > 0 {
            at -= 1;
            buf[at] = b'0' + part as u8;
        }
        if more == 0 {
            break;
        }
        end -= 18;
        buf[end..at].fill(b'0');
        at = end;
        m = more;
    }
    let from = (buf.len() - least).min(at);
    buf[from..at].fill(b'0');
    from
}

impl Numeric {
    /// Its text, but of a value that is no number or has more digits behind the point than most.
    #[inline]
    pub(crate) fn text(self, buf: &mut [u8; NUMERIC_LEN]) -> Option<&str> {
        let scale = usize::from(self.scale);
        if scale > 38 {
            return None;
        }
        let mut from = digits(self.mantissa.unsigned_abs(), scale + 1, buf);
        if scale > 0 {
            let point = buf.len() - scale - 1;
            buf.copy_within(from..=point, from - 1);
            buf[point] = b'.';
            from -= 1;
        }
        if self.mantissa < 0 {
            from -= 1;
            buf[from] = b'-';
        }
        std::str::from_utf8(&buf[from..]).ok()
    }

    /// Appends its text.
    #[inline]
    pub(crate) fn push_to(self, out: &mut String) {
        use fmt::Write;
        match self.text(&mut [0; NUMERIC_LEN]) {
            Some(text) => out.push_str(text),
            None => write!(out, "{self}").unwrap_or(()),
        }
    }
}

impl fmt::Display for Numeric {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(text) = self.text(&mut [0; NUMERIC_LEN]) {
            return f.write_str(text);
        }
        if self.is_special() {
            return f.write_str(match self.mantissa {
                0 => "NaN",
                m if m > 0 => "Infinity",
                _ => "-Infinity",
            });
        }
        let digits = self.mantissa.unsigned_abs().to_string();
        let scale = usize::from(self.scale);
        if self.mantissa < 0 {
            f.write_str("-")?;
        }
        // More of them than a mantissa has digits.
        write!(f, "0.{digits:0>scale$}")
    }
}
