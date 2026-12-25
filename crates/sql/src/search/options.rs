//! The storage parameters of a search index (`reloptions.c`).

use pscale_exec::plan::Weighing;
use pscale_exec::scalar::search::Configuration;
use pscale_exec::scalar::text::parse_bool;

use super::using::Written;
use super::{Method, configuration, invalid, undefined};
use crate::error::SqlResult;

/// The storage parameters that a definition gave, by name, each as it was written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options(Vec<(&'static str, String)>);

/// What a parameter may be.
#[derive(Clone, Copy)]
pub(super) enum Takes {
    Bool,
    /// Between the two.
    Integer(i32, i32),
    /// Likewise, of any number.
    Real(f64, f64),
    /// The name of a text search configuration.
    Configuration,
}

impl Method {
    /// Its parameters.
    fn parameters(self) -> &'static [(&'static str, Takes)] {
        match self {
            Method::Hnsw => &[
                ("m", Takes::Integer(2, 100)),
                ("ef_construction", Takes::Integer(4, 1_000)),
            ],
            Method::Ivfflat => &[("lists", Takes::Integer(1, 32_768))],
            // They say how Postgres's index gathers what is written to it, which is no part of this one.
            Method::Gin => &[
                ("fastupdate", Takes::Bool),
                ("gin_pending_list_limit", Takes::Integer(64, i32::MAX)),
            ],
            Method::Bm25 => &[
                ("text_config", Takes::Configuration),
                ("k1", Takes::Real(0.1, 10.0)),
                ("b", Takes::Real(0.0, 1.0)),
            ],
        }
    }
}

impl Takes {
    /// `parse_one_reloption`.
    fn check(self, name: &str, value: &str) -> SqlResult<()> {
        let out_of_bounds = |least: String, most: String| {
            let e = format!("value {value} out of bounds for option \"{name}\"");
            let valid = format!("Valid values are between \"{least}\" and \"{most}\".");
            Err(invalid(e).with_detail(valid))
        };
        let kind = match self {
            Takes::Configuration => {
                let Some(_) = configuration(value) else {
                    let e = format!("text search configuration \"{value}\" does not exist");
                    return Err(undefined(e));
                };
                return Ok(());
            }
            Takes::Real(least, most) => match real(value) {
                Some(v) if (least..=most).contains(&v) => return Ok(()),
                Some(_) => return out_of_bounds(format!("{least:.6}"), format!("{most:.6}")),
                None => "floating point",
            },
            Takes::Bool if value.trim() == value && parse_bool(value).is_ok() => return Ok(()),
            Takes::Bool => "boolean",
            Takes::Integer(least, most) => match integer(value) {
                Some(v) if (least..=most).contains(&v) => return Ok(()),
                Some(_) => return out_of_bounds(least.to_string(), most.to_string()),
                None => "integer",
            },
        };
        let e = format!("invalid value for {kind} option \"{name}\": {value}");
        Err(invalid(e))
    }
}

impl Options {
    /// The value of a parameter that is a number, if it was given.
    pub fn get(&self, name: &str) -> Option<i32> {
        integer(self.given(name)?)
    }

    fn given(&self, name: &str) -> Option<&str> {
        let given = self.0.iter().find(|(n, _)| *n == name)?;
        Some(&given.1)
    }

    /// The configuration that texts are read by, if it was given.
    pub fn configuration(&self) -> Option<Configuration> {
        configuration(self.given("text_config")?)
    }

    /// How texts are ranked.
    pub fn weighing(&self) -> Weighing {
        let is = |name, else_: f32| self.given(name).and_then(real).map_or(else_, |v| v as f32);
        let Weighing { k1, b } = Weighing::default();
        Weighing {
            k1: is("k1", k1),
            b: is("b", b),
        }
    }

    /// As the catalog keeps them: `m=16,ef_construction=64`.
    pub fn text(&self) -> String {
        let all: Vec<String> = self.0.iter().map(|(n, v)| format!("{n}={v}")).collect();
        all.join(",")
    }

    /// Reads what [`Options::text`] gave; `None` if it did not.
    pub fn of_text(method: Method, text: &str) -> Option<Options> {
        let one = |part: &str| {
            let (name, value) = part.split_once('=')?;
            let known = method.parameters().iter().find(|p| p.0 == name)?;
            known.1.check(name, value).ok()?;
            Some((known.0, value.to_string()))
        };
        text.split(',')
            .filter(|p| !p.is_empty())
            .map(one)
            .collect::<Option<_>>()
            .map(Options)
    }

    /// `transformRelOptions` and `parseRelOptions`.
    pub(super) fn read(method: Method, written: &[Written]) -> SqlResult<Options> {
        if let Some((space, ..)) = written.iter().find(|w| !w.0.is_empty()) {
            let e = format!("unrecognized parameter namespace \"{space}\"");
            return Err(invalid(e));
        }
        let mut out = Options::default();
        for (_, name, value) in written {
            let known = method.parameters().iter().find(|p| p.0 == name);
            let Some(&(known, takes)) = known else {
                return Err(invalid(format!("unrecognized parameter \"{name}\"")));
            };
            if out.0.iter().any(|(n, _)| *n == known) {
                let e = format!("parameter \"{name}\" specified more than once");
                return Err(invalid(e));
            }
            takes.check(name, value)?;
            out.0.push((known, value.clone()));
        }
        Ok(out)
    }
}

/// `parse_real` without a unit.
fn real(text: &str) -> Option<f64> {
    let text = text.trim_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r']);
    // Not what Rust reads besides: `inf`, `nan`.
    let numeric = |c: char| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '-' | '+');
    let v: f64 = text.parse().ok().filter(|_| text.chars().all(numeric))?;
    Some(v)
}

/// `parse_int` without a unit: decimal, hexadecimal or octal, or a fraction, rounded.
fn integer(text: &str) -> Option<i32> {
    let text = text.trim_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r']);
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    let hex = digits.starts_with("0x") || digits.starts_with("0X");
    if digits.contains(['.', 'e', 'E']) && !hex {
        // Not what Rust reads besides: `inf`, `nan`.
        if !digits.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
            return None;
        }
        let v = text.parse::<f64>().ok()?.round_ties_even();
        let fits = (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&v);
        return fits.then_some(v as i32);
    }
    let (digits, radix) = match digits.as_bytes() {
        [b'0', b'x' | b'X', ..] => (&digits[2..], 16),
        [b'0', _, ..] => (&digits[1..], 8),
        _ => (digits, 10),
    };
    if digits.starts_with(['-', '+']) {
        return None;
    }
    let v = i64::from_str_radix(digits, radix).ok()?;
    i32::try_from(if text.starts_with('-') { -v } else { v }).ok()
}

#[cfg(test)]
mod tests {
    use super::super::Metric;
    use super::*;

    #[test]
    fn a_parameter_is_read_as_postgres_reads_an_integer() {
        for (text, v) in [
            ("16", Some(16)),
            (" -3 ", Some(-3)),
            ("+4", Some(4)),
            ("0x1F", Some(31)),
            ("0x1e", Some(30)),
            ("0X1E", Some(30)),
            ("010", Some(8)),
            ("0", Some(0)),
            ("1.5", Some(2)),
            ("2.5", Some(2)),
            (".6", Some(1)),
            ("1e2", Some(100)),
            ("2147483647", Some(i32::MAX)),
            ("2147483648", None),
            ("3e9", None),
            ("-3e9", None),
            ("08", None),
            ("", None),
            ("-", None),
            ("--1", None),
            ("0x-1", None),
            ("inf", None),
            ("infinite", None),
            ("nan", None),
            ("true", None),
            ("16 kB", None),
        ] {
            assert_eq!(integer(text), v, "{text}");
        }
    }

    #[test]
    fn parameters_come_back_from_the_catalog() {
        let written = [("ef_construction", "100"), ("m", "8")]
            .map(|(n, v)| (String::new(), n.to_string(), v.to_string()));
        let o = Options::read(Method::Hnsw, &written).unwrap();
        assert_eq!(o.text(), "ef_construction=100,m=8");
        assert_eq!(Options::of_text(Method::Hnsw, &o.text()), Some(o));
        let none = Options::default();
        assert_eq!(Options::of_text(Method::Ivfflat, ""), Some(none));
        for bad in ["m=8", "lists", "lists=x"] {
            assert_eq!(Options::of_text(Method::Ivfflat, bad), None, "{bad}");
        }
        for m in [Metric::L2, Metric::InnerProduct, Metric::Cosine] {
            assert_eq!(Metric::of_class(m.class()), Some(m));
        }
    }
}
