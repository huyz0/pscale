//! `VACUUM`, `ANALYZE` (`ExecVacuum`) and `LOCK TABLE`.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{DefElem, LockStmt, VacuumStmt};

use super::copy::options::{flag, text};
use super::define::{TableName, table_name};
use crate::bind::{inner, string};
use crate::error::{SqlError, SqlResult, SqlState};

/// `VACUUM` or `ANALYZE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vacuum {
    /// Whether it is `VACUUM`.
    pub vacuums: bool,
    /// The tables it names, each with the columns to analyze; all if there are none.
    pub tables: Vec<(TableName, Vec<String>)>,
}

/// What a lock on a table keeps others from, weakest first (Postgres 17 docs §13.3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TableLock {
    /// Nothing but to drop or change the table.
    AccessShare,
    /// Beside that, the exclusive modes.
    RowShare,
    /// What a write takes.
    RowExclusive,
    /// Changes of the definition.
    ShareUpdateExclusive,
    /// Writes too.
    Share,
    /// Writes and each other.
    ShareRowExclusive,
    /// All but reads.
    Exclusive,
    /// Everything.
    AccessExclusive,
}

impl TableLock {
    fn new(mode: i32) -> SqlResult<Self> {
        Ok(match mode {
            1 => Self::AccessShare,
            2 => Self::RowShare,
            3 => Self::RowExclusive,
            4 => Self::ShareUpdateExclusive,
            5 => Self::Share,
            6 => Self::ShareRowExclusive,
            7 => Self::Exclusive,
            8 => Self::AccessExclusive,
            _ => return Err(SqlError::internal("a lock without its mode")),
        })
    }
}

/// `LOCK TABLE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lock {
    /// The tables, in the order to lock them.
    pub tables: Vec<TableName>,
    /// How.
    pub mode: TableLock,
    /// Fail where another has a lock in the way.
    pub nowait: bool,
}

pub(super) fn lock(sql: &str, l: &LockStmt) -> SqlResult<Lock> {
    let tables = l.relations.iter().map(|n| match inner(n) {
        Some(N::RangeVar(r)) => table_name(sql, Some(r)),
        _ => Err(SqlError::internal("a lock on no table")),
    });
    Ok(Lock {
        tables: tables.collect::<SqlResult<_>>()?,
        mode: TableLock::new(l.mode)?,
        nowait: l.nowait,
    })
}

/// The number that `s` begins with and what follows: decimal, with an exponent, or hexadecimal
/// without a sign. Unlike `strtol` it reads no octal one, nor `strtod`'s hexadecimal fractions.
fn number(s: &str) -> Option<(f64, &str)> {
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        let end = hex.find(|c: char| !c.is_ascii_hexdigit());
        let (n, unit) = hex.split_at(end.unwrap_or(hex.len()));
        return Some((i64::from_str_radix(n, 16).ok()? as f64, unit));
    }
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let sign = |s: &str| usize::from(s.starts_with(['-', '+']));
    let mut end = sign(s);
    end += digits(&s[end..]);
    if s[end..].starts_with('.') {
        end += 1 + digits(&s[end + 1..]);
    }
    if s[end..].starts_with(['e', 'E']) {
        let at = end + 1 + sign(&s[end + 1..]);
        // Without digits the `e` is the unit's.
        if digits(&s[at..]) > 0 {
            end = at + digits(&s[at..]);
        }
    }
    Some((s[..end].parse().ok()?, &s[end..]))
}

/// `parse_int` with `GUC_UNIT_KB`; what does not read may come with a hint.
fn kilobytes(s: &str) -> Result<i64, Option<&'static str>> {
    let s = s.trim();
    let (n, unit) = number(s).ok_or(None)?;
    let of = match unit.trim() {
        "B" => 1.0 / 1024.0,
        "" | "kB" => 1.0,
        "MB" => 1024.0,
        "GB" => 1024.0 * 1024.0,
        "TB" => 1024.0 * 1024.0 * 1024.0,
        _ => {
            let e = r#"Valid units for this parameter are "B", "kB", "MB", "GB", and "TB"."#;
            return Err(Some(e));
        }
    };
    let n = (n * of).round_ties_even();
    if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&n) {
        return Err(Some("Value exceeds integer range."));
    }
    Ok(n as i64)
}

/// What the options of a `VACUUM` say that another depends on.
#[derive(Default)]
struct Options {
    analyze: bool,
    freeze: bool,
    full: bool,
    skip_locked: bool,
    disable_page_skipping: bool,
    without_toast: bool,
    parallel: bool,
    limited: bool,
    skip_stats: bool,
    only_stats: bool,
}

impl Options {
    fn read(&mut self, sql: &str, d: &DefElem, vacuums: bool) -> SqlResult<()> {
        let wrong = |e: String| Err(SqlError::at(SqlState::SYNTAX_ERROR, e, sql, d.location));
        match &*d.defname {
            "verbose" => drop(flag(d)?),
            "skip_locked" => self.skip_locked = flag(d)?,
            "buffer_usage_limit" => {
                let hint = match kilobytes(&text(d)?) {
                    Ok(0 | 128..=16_777_216) => None,
                    Ok(_) => Some(None),
                    Err(hint) => Some(hint),
                };
                if let Some(hint) = hint {
                    let e = "BUFFER_USAGE_LIMIT option must be 0 or between 128 kB and 16777216 kB";
                    let e = SqlError::new(SqlState::INVALID_PARAMETER_VALUE, e);
                    return Err(hint.map_or_else(|| e.clone(), |h| e.clone().with_hint(h)));
                }
                self.limited = true;
            }
            name if !vacuums => return wrong(format!("unrecognized ANALYZE option \"{name}\"")),
            "analyze" => self.analyze = flag(d)?,
            "freeze" => self.freeze = flag(d)?,
            "full" => self.full = flag(d)?,
            "disable_page_skipping" => self.disable_page_skipping = flag(d)?,
            "index_cleanup" => {
                let is_auto = d.arg.as_deref().and_then(string);
                if !is_auto.is_some_and(|s| s.eq_ignore_ascii_case("auto")) {
                    flag(d)?;
                }
            }
            "process_main" | "truncate" => drop(flag(d)?),
            "process_toast" => self.without_toast = !flag(d)?,
            "parallel" => match d.arg.as_deref().map(inner) {
                None => {
                    return wrong("parallel option requires a value between 0 and 1024".into());
                }
                Some(Some(N::Integer(n))) if (0..=1024).contains(&n.ival) => {
                    self.parallel = n.ival > 0;
                }
                Some(Some(N::Integer(_))) => {
                    let e = "parallel workers for vacuum must be between 0 and 1024";
                    return wrong(e.into());
                }
                Some(_) => {
                    let e = "parallel requires an integer value";
                    return Err(SqlError::new(SqlState::SYNTAX_ERROR, e));
                }
            },
            "skip_database_stats" => self.skip_stats = flag(d)?,
            "only_database_stats" => self.only_stats = flag(d)?,
            name => return wrong(format!("unrecognized VACUUM option \"{name}\"")),
        }
        Ok(())
    }

    /// Those that do not go together; `columns` and `tables` say whether it names any.
    fn check(&self, columns: bool, tables: bool) -> SqlResult<()> {
        let others = self.analyze
            || self.freeze
            || self.full
            || self.skip_locked
            || self.disable_page_skipping
            || self.skip_stats;
        for (is, e) in [
            (
                self.full && self.parallel,
                "VACUUM FULL cannot be performed in parallel",
            ),
            (
                self.limited && self.full && !self.analyze,
                "BUFFER_USAGE_LIMIT cannot be specified for VACUUM FULL",
            ),
            (
                columns && !self.analyze,
                "ANALYZE option must be specified when a column list is provided",
            ),
            (
                self.full && self.disable_page_skipping,
                "VACUUM option DISABLE_PAGE_SKIPPING cannot be used with FULL",
            ),
            (
                self.full && self.without_toast,
                "PROCESS_TOAST required with VACUUM FULL",
            ),
            (
                self.only_stats && tables,
                "ONLY_DATABASE_STATS cannot be specified with a list of tables",
            ),
            (
                self.only_stats && others,
                "ONLY_DATABASE_STATS cannot be specified with other VACUUM options",
            ),
        ] {
            if is {
                return Err(SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e));
            }
        }
        Ok(())
    }
}

/// `VACUUM` or `ANALYZE`, whose options are checked and then do nothing.
pub(super) fn vacuum(sql: &str, v: &VacuumStmt) -> SqlResult<Vacuum> {
    let mut o = Options::default();
    for d in &v.options {
        if let Some(N::DefElem(d)) = inner(d) {
            o.read(sql, d, v.is_vacuumcmd)?;
        }
    }
    o.analyze |= !v.is_vacuumcmd;
    let mut tables = Vec::with_capacity(v.rels.len());
    for n in &v.rels {
        if let Some(N::VacuumRelation(r)) = inner(n) {
            let columns = r.va_cols.iter().filter_map(string).map(str::to_string);
            tables.push((table_name(sql, r.relation.as_ref())?, columns.collect()));
        }
    }
    let columns = tables.iter().any(|(_, c): &(_, Vec<_>)| !c.is_empty());
    o.check(columns, !tables.is_empty())?;
    Ok(Vacuum {
        vacuums: v.is_vacuumcmd,
        tables,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_ends_where_its_unit_begins() {
        for (s, n, unit) in [
            ("12", 12.0, ""),
            ("-1.5e+2kB", -150.0, "kB"),
            (".5MB", 0.5, "MB"),
            ("1e", 1.0, "e"),
            ("1e+", 1.0, "e+"),
            ("0x1F kB", 31.0, " kB"),
        ] {
            assert_eq!(number(s), Some((n, unit)), "{s}");
        }
        for s in ["", ".", "-", "x", "0x", "e5"] {
            assert_eq!(number(s), None, "{s}");
        }
        // Read once, however long: each `e` was tried as an end before.
        let long = "1".repeat(1 << 20) + &"e".repeat(1 << 20);
        assert_eq!(number(&long).map(|(_, unit)| unit.len()), Some(1 << 20));
    }
}
