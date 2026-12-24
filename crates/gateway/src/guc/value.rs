//! Reading and printing one setting's value, with Postgres's errors.

use pscale_exec::scalar::search::Configuration;
use pscale_exec::scalar::tz::Zone;
use pscale_exec::scalar::{Style, interval_in};
use pscale_sql::plan::from_exec;
use pscale_sql::utility::SetValue;
use pscale_sql::{SqlError, SqlState};
use pscale_wire::startup::clean_ascii;

use super::table::{INT_MAX, Kind, Setting};

pub(super) fn invalid(name: &str, value: &str) -> SqlError {
    SqlError::new(
        SqlState::INVALID_PARAMETER_VALUE,
        format!("invalid value for parameter \"{name}\": \"{value}\""),
    )
}

/// The value `SHOW` prints once `new` is set. `typed` is the name as the command wrote it, `old`
/// the value before.
pub(super) fn check(
    s: &Setting,
    typed: &str,
    new: &[SetValue],
    old: &str,
) -> Result<String, SqlError> {
    let v = new.first().map_or("", SetValue::as_str);
    Ok(match s.kind {
        Kind::Bool => {
            let b = boolean(v).ok_or_else(|| {
                SqlError::new(
                    SqlState::INVALID_PARAMETER_VALUE,
                    format!("parameter \"{typed}\" requires a Boolean value"),
                )
            })?;
            if b && s.name == "default_with_oids" {
                let e = "tables declared WITH OIDS are not supported";
                return Err(SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e));
            }
            if b { "on" } else { "off" }.into()
        }
        Kind::Millis { min } => {
            let n = number(s.name, v, Some(&TIME), min, INT_MAX)?;
            if s.name == "idle_in_transaction_session_timeout" && n > 0 {
                return Err(SqlError::unsupported(s.name));
            }
            TIME.print(n)
        }
        Kind::Kilobytes { min } => MEMORY.print(number(s.name, v, Some(&MEMORY), min, INT_MAX)?),
        Kind::Int { min, max } => number(s.name, v, None, min, max)?.to_string(),
        Kind::Blocks { min, max } => {
            MEMORY.print(number(s.name, v, Some(&BLOCKS), min, max)? * BLOCK_KILOBYTES)
        }
        Kind::Real { min, max } => short(real(s.name, v, None, min, max)?),
        Kind::RealMillis { min, max } => TIME.print_real(real(s.name, v, Some(&TIME), min, max)?),
        Kind::Enum(all) => match enumerated(all, v) {
            Some(e) => e.into(),
            None => {
                return Err(
                    invalid(typed, v).with_hint(format!("Available values: {}.", all.join(", ")))
                );
            }
        },
        Kind::Text => clean_ascii(v.as_bytes()),
        Kind::Locale => {
            // Those of every system: which others Postgres takes hangs on what is installed.
            let known = [
                "",
                "C",
                "POSIX",
                "C.UTF-8",
                "C.utf8",
                "en_US.UTF-8",
                "en_US.utf8",
            ];
            if !known.contains(&v) {
                return Err(invalid(s.name, v));
            }
            v.into()
        }
        Kind::SearchPath => {
            let all: Vec<String> = new.iter().map(|v| quoted(v.as_str())).collect();
            all.join(", ")
        }
        Kind::DateStyle => date_style(s.name, new, old)?,
        Kind::Search => search(typed, v)?,
        Kind::TimeZone => time_zone(s.name, &new[0])?,
        Kind::Encoding => {
            let plain: String = v.chars().filter(char::is_ascii_alphanumeric).collect();
            match &*plain.to_ascii_lowercase() {
                "utf8" | "unicode" => "UTF8".into(),
                "sqlascii" | "latin1" | "latin9" | "win1252" | "iso88591" => {
                    return Err(SqlError::unsupported(&format!("client encoding {v}")));
                }
                _ => return Err(invalid(s.name, v)),
            }
        }
        Kind::Internal | Kind::Startup => unreachable!("refused before"),
    })
}

/// `config_enum_lookup_by_name`, with the words a boolean-like list also takes.
fn enumerated(all: &[&'static str], v: &str) -> Option<&'static str> {
    if let Some(e) = all.iter().find(|e| e.eq_ignore_ascii_case(v)) {
        return Some(e);
    }
    let b = match &*v.to_ascii_lowercase() {
        "true" | "yes" | "1" => "on",
        "false" | "no" | "0" => "off",
        _ => return None,
    };
    all.iter().find(|e| **e == b).copied()
}

/// `parse_bool`: a word, or as much of its start as tells it apart.
pub(crate) fn boolean(v: &str) -> Option<bool> {
    let v = v.to_ascii_lowercase();
    if v.is_empty() {
        return None;
    }
    match &*v {
        "1" | "on" => Some(true),
        "0" | "of" | "off" => Some(false),
        _ if "true".starts_with(&*v) || "yes".starts_with(&*v) => Some(true),
        _ if "false".starts_with(&*v) || "no".starts_with(&*v) => Some(false),
        _ => None,
    }
}

/// A setting's units: how many of the base unit each is, the largest last.
struct Units {
    names: &'static [(&'static str, f64)],
    /// The base unit's place in `names`.
    base: usize,
    hint: &'static str,
}

const TIME: Units = Units {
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

const MEMORY: Units = Units {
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

const BLOCK_KILOBYTES: i64 = 8;

const BLOCKS: Units = Units {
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
    fn print_real(&self, v: f64) -> String {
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
    fn print(&self, n: i64) -> String {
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
        let digits = text.trim_end_matches(char::is_alphabetic);
        let unit = &text[digits.len()..];
        let size = match unit {
            "" => 1.0,
            u => self.names.iter().find(|(n, _)| *n == u)?.1,
        };
        Some((digits.parse::<f64>().ok()? * size) as i64)
    }
}

/// A `SHOW`n time in milliseconds.
pub(super) fn millis(text: &str) -> u64 {
    TIME.parse(text).map_or(0, |v| v.unsigned_abs())
}

/// C's `%g`: six digits, an exponent for what is very large or small.
fn short(v: f64) -> String {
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
fn number(name: &str, v: &str, units: Option<&Units>, min: i64, max: i64) -> Result<i64, SqlError> {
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
fn real(name: &str, v: &str, units: Option<&Units>, min: f64, max: f64) -> Result<f64, SqlError> {
    let n = amount(name, v, units)?;
    if n < min || n > max {
        return Err(out_of_range(name, units, &short(n), [min, max].map(short)));
    }
    Ok(n)
}

/// `quote_identifier`, but for keywords.
fn quoted(name: &str) -> String {
    let plain = name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if plain {
        name.to_string()
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

/// `SplitIdentifierString`: names with commas between them, quoted or folded to lower case;
/// `None` if it is no such list.
pub(super) fn split_list(text: &str) -> Option<Vec<String>> {
    split(text, ',')
}

/// The same with another mark between them.
fn split(text: &str, mark: char) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut rest = text.trim();
    if rest.is_empty() {
        return Some(out);
    }
    loop {
        let mut name = String::new();
        if let Some(q) = rest.strip_prefix('"') {
            rest = q;
            loop {
                let at = rest.find('"')?;
                name.push_str(&rest[..at]);
                rest = &rest[at + 1..];
                match rest.strip_prefix('"') {
                    Some(r) => {
                        name.push('"');
                        rest = r;
                    }
                    None => break,
                }
            }
        } else {
            let at = rest
                .find(|c: char| c == mark || c.is_whitespace())
                .unwrap_or(rest.len());
            name = rest[..at].to_ascii_lowercase();
            rest = &rest[at..];
            if name.is_empty() {
                return None;
            }
        }
        out.push(name);
        rest = rest.trim_start();
        if rest.is_empty() {
            return Some(out);
        }
        rest = rest.strip_prefix(mark)?.trim_start();
    }
}

/// `check_default_text_search_config`: a configuration with its schema.
fn search(name: &str, v: &str) -> Result<String, SqlError> {
    let names = split(v, '.').unwrap_or_default();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let found = match names[..] {
        [config] | ["pg_catalog", config] => Configuration::named(config),
        [_, _, _, _, ..] => {
            let whole = names.join(".");
            let e = format!("improper qualified name (too many dotted names): {whole}");
            return Err(SqlError::new(SqlState::SYNTAX_ERROR, e));
        }
        // A database: not even the session's own is taken.
        [_, _, _] => {
            let whole = names.join(".");
            let e = format!("cross-database references are not implemented: {whole}");
            return Err(SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e));
        }
        _ => None,
    };
    let found = found.ok_or_else(|| invalid(name, v))?;
    Ok(format!("pg_catalog.{}", found.name()))
}

/// `check_datestyle`: words for the output style and the field order, each at most once.
fn date_style(name: &str, new: &[SetValue], old: &str) -> Result<String, SqlError> {
    let whole: Vec<&str> = new.iter().map(SetValue::as_str).collect();
    let whole = whole.join(", ");
    let (old_style, old_order) = old.split_once(", ").unwrap_or(("ISO", "MDY"));
    let (mut style, mut order): (Option<&str>, Option<&str>) = (None, None);
    let words = split_list(&whole)
        .ok_or_else(|| invalid(name, &whole).with_detail("List syntax is invalid."))?;
    let mut conflict = false;
    for w in &words {
        let mut set = |slot: &mut Option<&'static str>, v: &'static str| {
            conflict |= slot.is_some_and(|s| s != v);
            *slot = Some(v);
        };
        // Each word may be longer than what tells it apart.
        match &**w {
            w if w.starts_with("iso") => set(&mut style, "ISO"),
            w if w.starts_with("sql") => set(&mut style, "SQL"),
            w if w.starts_with("postgres") => set(&mut style, "Postgres"),
            w if w.starts_with("german") => {
                set(&mut style, "German");
                // German implies day first unless the list says otherwise.
                if order.is_none() && !words.iter().any(|w| is_order(w)) {
                    order = Some("DMY");
                }
            }
            "ymd" => set(&mut order, "YMD"),
            "dmy" | "european" | "euro" => set(&mut order, "DMY"),
            "mdy" | "us" | "noneuro" | "noneuropean" => set(&mut order, "MDY"),
            w if w.starts_with("euro") => set(&mut order, "DMY"),
            w if w.starts_with("noneuro") => set(&mut order, "MDY"),
            // What `RESET` gives, for what the list does not say; no conflict.
            "default" => {
                style = style.or(Some("ISO"));
                order = order.or(Some("MDY"));
            }
            _ => {
                return Err(
                    invalid(name, &whole).with_detail(format!("Unrecognized key word: \"{w}\"."))
                );
            }
        }
    }
    if conflict {
        return Err(invalid(name, &whole).with_detail("Conflicting \"datestyle\" specifications."));
    }
    Ok(format!(
        "{}, {}",
        style.unwrap_or(old_style),
        order.unwrap_or(old_order)
    ))
}

fn is_order(w: &str) -> bool {
    matches!(w, "ymd" | "dmy" | "mdy" | "us") || w.starts_with("euro") || w.starts_with("noneuro")
}

/// The number that is all of `s`, as C's `strtod` reads it.
fn strtod(s: &str) -> Option<f64> {
    let s = s.trim_start_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r']);
    let unsigned = s.strip_prefix(['-', '+']).unwrap_or(s);
    let Some(hex) = unsigned.strip_prefix("0x").or(unsigned.strip_prefix("0X")) else {
        return s.parse().ok();
    };
    let (digits, power) = hex.split_once(['p', 'P']).unwrap_or((hex, "0"));
    let (whole, part) = digits.split_once('.').unwrap_or((digits, ""));
    let mut v = 0.0;
    for c in whole.chars().chain(part.chars()) {
        v = v * 16.0 + f64::from(c.to_digit(16)?);
    }
    if whole.len() + part.len() == 0 {
        return None;
    }
    let power = power.parse::<i32>().ok()?;
    v *= 2f64.powi(power.saturating_sub(4 * i32::try_from(part.len()).ok()?));
    Some(if s.starts_with('-') { -v } else { v })
}

/// `check_timezone`: an interval from UTC, hours from it, a name that Postgres 17.12's
/// `pg_timezone_names` lists, or a POSIX string.
fn time_zone(name: &str, new: &SetValue) -> Result<String, SqlError> {
    let v = new.as_str();
    let range = || invalid(name, v).with_detail("UTC timezone offset is out of range.");
    // The seconds west of UTC as `pg_tzset_offset` takes them, which refuses 168 hours.
    let fixed = |west: f64| {
        let west = Some(west as i32).filter(|w| w.unsigned_abs() < 168 * 3600);
        let zone = west.and_then(Zone::fixed).ok_or_else(range)?;
        Ok(zone.name().into())
    };
    if v.get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case("interval"))
    {
        let text = v[8..].trim_ascii_start().strip_prefix('\'');
        let text = text.and_then(|t| t.strip_suffix('\''));
        let text = text.filter(|t| !t.contains('\''));
        let text = text.ok_or_else(|| invalid(name, v))?;
        let i = interval_in(text.as_bytes(), -1, <&Style>::default()).map_err(from_exec)?;
        let refused = |unit| {
            let why = format!("Cannot specify {unit} in time zone interval.");
            Err(invalid(name, v).with_detail(why))
        };
        return match (i.months, i.days) {
            (0, 0) => fixed(-((i.micros / 1_000_000) as f64)),
            (0, _) => refused("days"),
            _ => refused("months"),
        };
    }
    if let Some(h) = strtod(v) {
        // No integer holds what is not a number.
        return fixed(if h.is_nan() { f64::MAX } else { -h * 3600.0 });
    }
    let zone = Zone::named(v.as_bytes()).ok_or_else(|| invalid(name, v))?;
    // `pg_tz_acceptable`: at 2000-01-01 it was a whole number of minutes from UTC.
    if zone.offset_at(946_684_800) % 60 != 0 {
        let e = format!("time zone \"{v}\" appears to use leap seconds");
        let e = SqlError::new(SqlState::INVALID_PARAMETER_VALUE, e);
        return Err(e.with_detail("PostgreSQL does not support leap seconds."));
    }
    Ok(zone.name().into())
}
