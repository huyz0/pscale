//! `pg_settings`: every setting with what Postgres says of it (`guc_funcs.c`), in `settings.tsv`.

use std::sync::Arc;

use pscale_exec::Result;
use pscale_exec::sets::Row;
use pscale_exec::types::array::{self, Dim};
use pscale_exec::types::{Datum, TypeKind};

use super::table::{Kind, SETTINGS, Setting};
use super::{Gucs, units};

/// A line of `settings.tsv` behind the name.
struct Known {
    unit: &'static str,
    category: &'static str,
    more: &'static str,
    context: &'static str,
    kind: &'static str,
    min: &'static str,
    max: &'static str,
    words: &'static str,
}

fn known(name: &str) -> Option<Known> {
    let lines = include_str!("settings.tsv").lines();
    let line = { lines }.find_map(|l| l.strip_prefix(name)?.strip_prefix('\t'))?;
    let mut fields = line.split('\t');
    let mut next = || fields.next().unwrap_or_default();
    Some(Known {
        unit: next(),
        category: next(),
        more: next(),
        context: next(),
        kind: next(),
        min: next(),
        max: next(),
        words: next(),
    })
}

/// What is said of one that Postgres itself has not: pgvector's.
fn other(kind: Kind) -> Known {
    Known {
        unit: "",
        category: "Customized Options",
        more: "",
        context: "user",
        kind: match kind {
            Kind::Bool => "bool",
            Kind::Real { .. } | Kind::RealMillis { .. } => "real",
            Kind::Enum(_) => "enum",
            Kind::Int { .. } => "integer",
            _ => "string",
        },
        min: "",
        max: "",
        words: "",
    }
}

fn text(s: &str) -> Datum {
    Datum::Text(s.into())
}

fn some(s: &str) -> Datum {
    if s.is_empty() { Datum::Null } else { text(s) }
}

/// The words that an enumeration takes.
fn words(kind: Kind, known: &Known) -> Result<Datum> {
    let all: Vec<&str> = match kind {
        _ if known.kind != "enum" => return Ok(Datum::Null),
        _ if !known.words.is_empty() => known.words.split(',').collect(),
        Kind::Enum(all) => all.to_vec(),
        _ => return Ok(Datum::Null),
    };
    let dims = [Dim {
        len: all.len() as i32,
        lower: 1,
    }];
    let mut all = all.into_iter().map(text);
    let each = |_| Ok(all.next().unwrap_or(Datum::Null));
    Ok(Datum::Array(array::build(TypeKind::Text, &dims, each)?))
}

/// The bounds of a number, where `settings.tsv` has none.
fn bounds(kind: Kind) -> Option<[String; 2]> {
    match kind {
        Kind::Int { min, max } => Some([min.to_string(), max.to_string()]),
        Kind::Real { min, max } => Some([min.to_string(), max.to_string()]),
        _ => None,
    }
}

/// What the transaction has rather than the session.
const MODES: [Setting; 3] = [
    Setting {
        name: "transaction_deferrable",
        kind: Kind::Bool,
        default: "off",
        about: "Whether to defer a read-only serializable transaction until it can be executed with no \
                possible serialization failures.",
    },
    Setting {
        name: "transaction_isolation",
        kind: Kind::Enum(&[]),
        default: "read committed",
        about: "Sets the current transaction's isolation level.",
    },
    Setting {
        name: "transaction_read_only",
        kind: Kind::Bool,
        default: "off",
        about: "Sets the current transaction's read-only status.",
    },
];

fn row(s: &Setting, [now, reset]: [&str; 2], source: &str) -> Result<Row> {
    let known = known(s.name).unwrap_or_else(|| other(s.kind));
    let plain = |v: &str| text(&units::plain(s.kind, v));
    let bounds = bounds(s.kind).filter(|_| known.max.is_empty());
    let [min, max] = bounds.map_or([some(known.min), some(known.max)], |b| b.map(|b| text(&b)));
    Ok(vec![
        text(s.name),
        plain(now),
        some(known.unit),
        text(known.category),
        text(s.about),
        some(known.more),
        text(known.context),
        text(known.kind),
        text(source),
        min,
        max,
        words(s.kind, &known)?,
        plain(s.default),
        plain(reset),
        Datum::Null,
        Datum::Null,
        Datum::Bool(false),
    ])
}

impl Gucs {
    /// The rows of `pg_show_all_settings`, with the value that `mode` has for a setting which is
    /// the transaction's.
    pub(crate) fn rows(&self, mode: impl Fn(&str) -> Option<String>) -> Result<Vec<Row>> {
        let values = self.now.text.iter().zip(&self.base.text);
        let all = SETTINGS.iter().zip(values);
        let all = all.filter(|(s, _)| s.is_listed());
        let mut rows = Vec::with_capacity(SETTINGS.len() + MODES.len());
        for (s, (now, reset)) in all {
            let source = match s.kind {
                // Each `SET` makes a text, and `RESET` takes that of the start.
                _ if !Arc::ptr_eq(now, reset) => "session",
                _ if **reset == *s.default => "default",
                Kind::Startup => "command line",
                _ => "client",
            };
            rows.push(row(s, [now, reset], source)?);
        }
        for s in &MODES {
            let now = mode(s.name);
            let now = now.as_deref().unwrap_or(s.default);
            // Each transaction begins with one that the server sets.
            let source = match now == s.default {
                true => "override",
                false => "session",
            };
            rows.push(row(s, [now, s.default], source)?);
        }
        rows.sort_by_cached_key(|r| match &r[0] {
            Datum::Text(name) => name.to_ascii_lowercase(),
            _ => String::new(),
        });
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_is_known_of_every_setting_that_postgres_has() {
        for s in SETTINGS.iter().filter(|s| s.is_listed()) {
            assert_eq!(known(s.name).is_none(), s.name.contains('.'), "{}", s.name);
        }
    }

    #[test]
    fn a_setting_tells_who_set_it() {
        let mut g = Gucs::new("db", "ann", 7);
        g.set_at_startup("application_name", "psql").unwrap();
        g.set_text("work_mem", Some("4MB"), false).unwrap();
        let of = |g: &Gucs, name: &str| {
            let rows = g.rows(|_| None).unwrap();
            rows.into_iter().find(|r| r[0] == text(name)).unwrap()[8].clone()
        };
        assert_eq!(of(&g, "work_mem"), text("session"));
        assert_eq!(of(&g, "max_connections"), text("command line"));
        assert_eq!(of(&g, "application_name"), text("client"));
        g.set_text("work_mem", None, false).unwrap();
        assert_eq!(of(&g, "work_mem"), text("default"));
    }
}
