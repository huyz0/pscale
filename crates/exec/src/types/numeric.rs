//! The `numeric` value type.

use std::fmt;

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

    /// Whether this is `NaN` or an infinity.
    pub fn is_special(self) -> bool {
        self.scale == Numeric::SPECIAL
    }

    /// Whether this is `NaN`.
    pub fn is_nan(self) -> bool {
        self == Numeric::NAN
    }
}

impl fmt::Display for Numeric {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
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
        if scale == 0 {
            return f.write_str(&digits);
        }
        if digits.len() <= scale {
            f.write_str("0.")?;
            for _ in digits.len()..scale {
                f.write_str("0")?;
            }
            return f.write_str(&digits);
        }
        let (int, frac) = digits.split_at(digits.len() - scale);
        write!(f, "{int}.{frac}")
    }
}
