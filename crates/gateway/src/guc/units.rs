//! Numbers of settings with their units (`guc.c`).

use std::borrow::Cow;

use pscale_sql::{SqlError, SqlState};

use super::table::{INT_MAX, Kind};
use super::value::invalid;

/// A setting's units: how many of the base unit each is, the largest last.
pub(super) struct Units {
    names: &'static [(&'static str, f64)],
    /// The base unit's place in `names`.
    base: usize,
    hint: &'static str,
}

pub(super) const TIME: Units = Units {
    names: &[
        ("us", 0.001),
        ("ms", 1.0),
        ("s", 1e3),
        ("min", 6e4),
        ("h", 3.6e6),
        ("d", 8.64e7),
    ],
    base: 1,
    hint: "Valid units for this parameter are \"us\", \"ms\", \"s\", \"min\", \"h\", and \"d\".",
};

pub(super) const MEMORY: Units = Units {
    names: &[
        ("B", 1.0 / 1024.0),
        ("kB", 1.0),
        ("MB", 1024.0),
        ("GB", 1_048_576.0),
        ("TB", 1_073_741_824.0),
    ],
    base: 1,
    hint: "Valid units for this parameter are \"B\", \"kB\", \"MB\", \"GB\", and \"TB\".",
};

pub(super) const BLOCK_KILOBYTES: i64 = 8;

pub(super) const BLOCKS: Units = Units {
    names: &[
        ("B", 1.0 / 8192.0),
        ("8kB", 1.0),
        ("kB", 1.0 / 8.0),
        ("MB", 128.0),
        ("GB", 131_072.0),
        ("TB", 134_217_728.0),
    ],
    base: 1,
    hint: MEMORY.hint,
};

impl Units {
    /// `convert_real_from_base_unit`: the same for a number that need not be whole.
    pub(super) fn print_real(&self, v: f64) -> String {
        if v <= 0.0 {
            return short(v);
        }
        let whole = |(_, size): &&(&str, f64)| {
            let n = v / size;
            (n.round_ties_even() / n - 1.0).abs() <= 1e-8
        };
        let (name, size) = self.names.iter().rfind(whole).unwrap_or(&self.names[0]);
        format!("{}{name}", short(v / size))
    }

    /// The value in the largest unit that holds it whole.
    pub(super) fn print(&self, n: i64) -> String {
        if n == 0 {
            return "0".into();
        }
        let whole = |(_, size): &&(&str, f64)| n % (*size as i64) == 0;
        let (name, size) = self.names[self.base..]
            .iter()
            .rfind(whole)
            .unwrap_or(&self.names[self.base]);
        format!("{}{name}", n / (*size as i64))
    }

    /// Its value in base units.
    pub(super) fn parse(&self, text: &str) -> Option<i64> {
        self.amount(text).map(|n| n as i64)
    }

    fn amount(&self, text: &str) -> Option<f64> {
        let digits = text.trim_end_matches(char::is_alphabetic);
        let unit = &text[digits.len()..];
        let size = match unit {
            "" => 1.0,
            u => self.names.iter().find(|(n, _)| *n == u)?.1,
        };
        Some(digits.parse::<f64>().ok()? * size)
    }
}

/// A `SHOW`n time in milliseconds.
pub(super) fn millis(text: &str) -> u64 {
    TIME.parse(text).map_or(0, |v| v.unsigned_abs())
}

/// A `SHOW`n value as `pg_settings` has it: a number of base units, without one.
pub(super) fn plain(kind: Kind, text: &str) -> Cow<'_, str> {
    let units = match kind {
        Kind::Millis { .. } | Kind::RealMillis { .. } => &TIME,
        Kind::Kilobytes { .. } => &MEMORY,
        Kind::Blocks { .. } => &BLOCKS,
        _ => return Cow::Borrowed(text),
    };
    let Some(n) = units.amount(text) else {
        return Cow::Borrowed(text);
    };
    Cow::Owned(match kind {
        Kind::RealMillis { .. } => short(n),
        _ => (n as i64).to_string(),
    })
}

/// C's `%g`: six digits, an exponent for what is very large or small.
pub(super) fn short(v: f64) -> String {
    if v == 0.0 || !v.is_finite() {
        return v.to_string();
    }
    let rounded = format!("{v:.5e}");
    let (digits, power) = rounded.split_once('e').unwrap_or((&rounded, "0"));
    let power: i32 = power.parse().unwrap_or(0);
    if (-4..6).contains(&power) {
        return rounded.parse::<f64>().unwrap_or(v).to_string();
    }
    let digits = digits.trim_end_matches('0').trim_end_matches('.');
    let sign = if power < 0 { '-' } else { '+' };
    format!("{digits}e{sign}{:02}", power.abs())
}

/// The number at the start of `v` in base units, an optional unit after it.
fn amount(name: &str, v: &str, units: Option<&Units>) -> Result<f64, SqlError> {
    let text = v.trim();
    let is_number = |c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E');
    let mut end = text.find(|c| !is_number(c)).unwrap_or(text.len());
    // An `e` with no digits after it begins no exponent.
    while end > 0 && text[..end].parse::<f64>().is_err() {
        end -= 1;
    }
    let n: f64 = text[..end].parse().map_err(|_| invalid(name, v))?;
    let unit = text[end..].trim();
    if unit.is_empty() {
        return Ok(n);
    }
    let units = units.ok_or_else(|| invalid(name, v))?;
    let size = units.names.iter().find(|(u, _)| *u == unit);
    let size = size.ok_or_else(|| invalid(name, v).with_hint(units.hint))?;
    Ok(n * size.1)
}

fn out_of_range(name: &str, units: Option<&Units>, n: &str, range: [String; 2]) -> SqlError {
    let u = units.map_or(String::new(), |u| format!(" {}", u.names[u.base].0));
    let [min, max] = range;
    SqlError::new(
        SqlState::INVALID_PARAMETER_VALUE,
        format!(
            "{n}{u} is outside the valid range for parameter \"{name}\" ({min}{u} .. {max}{u})"
        ),
    )
}

/// `parse_and_validate_value` for a whole number.
pub(super) fn number(
    name: &str,
    v: &str,
    units: Option<&Units>,
    min: i64,
    max: i64,
) -> Result<i64, SqlError> {
    let n = amount(name, v, units)?.round_ties_even();
    if n.abs() > INT_MAX as f64 {
        return Err(invalid(name, v).with_hint("Value exceeds integer range."));
    }
    let n = n as i64;
    if n < min || n > max {
        let range = [min, max].map(|n| n.to_string());
        return Err(out_of_range(name, units, &n.to_string(), range));
    }
    Ok(n)
}

/// The same for a `real`.
pub(super) fn real(
    name: &str,
    v: &str,
    units: Option<&Units>,
    min: f64,
    max: f64,
) -> Result<f64, SqlError> {
    let n = amount(name, v, units)?;
    if n < min || n > max {
        return Err(out_of_range(name, units, &short(n), [min, max].map(short)));
    }
    Ok(n)
}
