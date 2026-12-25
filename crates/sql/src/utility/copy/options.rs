//! The options of `COPY` as `ProcessCopyOptions` (`copy.c`) reads them.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{CopyStmt, DefElem};
use pscale_exec::func::encoding_number;

use super::super::boolean;
use super::{Columns, CopyFormat, CopyOptions, Header, error, invalid, unsupported};
use crate::bind::{inner, string};
use crate::error::{SqlError, SqlResult, SqlState, char_position};

/// `defGetString`.
pub(in crate::utility) fn text(d: &DefElem) -> SqlResult<String> {
    let Some(arg) = d.arg.as_deref().and_then(inner) else {
        let e = format!("{} requires a parameter", d.defname);
        return Err(error(SqlState::SYNTAX_ERROR, e));
    };
    Ok(match arg {
        N::Integer(i) => i.ival.to_string(),
        N::Float(f) => f.fval.clone(),
        N::Boolean(b) => b.boolval.to_string(),
        N::String(s) => s.sval.clone(),
        N::AStar(_) => "*".to_string(),
        N::List(l) => {
            let names: Vec<&str> = l.items.iter().filter_map(string).collect();
            names.join(".")
        }
        _ => return Err(SqlError::unsupported("this COPY option's value")),
    })
}

/// `defGetBoolean`.
pub(in crate::utility) fn flag(d: &DefElem) -> SqlResult<bool> {
    let found = d.arg.as_deref().map_or(Some(true), boolean);
    found.ok_or_else(|| {
        let e = format!("{} requires a Boolean value", d.defname);
        error(SqlState::SYNTAX_ERROR, e)
    })
}

fn header(d: &DefElem, from: bool) -> SqlResult<Header> {
    let arg = d.arg.as_deref();
    if let Some(on) = arg.map_or(Some(true), boolean) {
        return Ok(if on { Header::Names } else { Header::None });
    }
    let is_match = arg.and_then(string);
    match is_match.filter(|s| s.eq_ignore_ascii_case("match")) {
        Some(_) if from => Ok(Header::Match),
        Some(s) => Err(unsupported(format!(
            "cannot use \"{s}\" with HEADER in COPY TO"
        ))),
        None => {
            let e = format!("{} requires a Boolean value or \"match\"", d.defname);
            Err(error(SqlState::SYNTAX_ERROR, e))
        }
    }
}

/// What the options say, before those that are missing are filled in.
#[derive(Default)]
struct Given {
    format: Option<CopyFormat>,
    freeze: Option<bool>,
    delimiter: Option<String>,
    null: Option<String>,
    default: Option<String>,
    header: Option<Header>,
    quote: Option<String>,
    escape: Option<String>,
    force_quote: Columns,
    force_not_null: Columns,
    force_null: Columns,
    /// `convert_selectively`, which `file_fdw` gives.
    selected: Columns,
    encoding: Option<i32>,
    skips_errors: Option<bool>,
    verbose: Option<bool>,
}

/// Fills an option that may be given once.
struct Once<'a> {
    sql: &'a str,
    d: &'a DefElem,
}

impl Once<'_> {
    fn at(&self, mut e: SqlError) -> SqlError {
        e.position = char_position(self.sql, self.d.location);
        e
    }

    fn check(&self, given: bool) -> SqlResult<()> {
        let e = "conflicting or redundant options";
        match given {
            true => Err(self.at(error(SqlState::SYNTAX_ERROR, e))),
            false => Ok(()),
        }
    }

    fn set<T>(&self, to: &mut Option<T>, read: impl FnOnce() -> SqlResult<T>) -> SqlResult<()> {
        self.check(to.is_some())?;
        *to = Some(read()?);
        Ok(())
    }

    fn columns(&self, to: &mut Columns) -> SqlResult<()> {
        self.check(*to != Columns::None)?;
        *to = match self.d.arg.as_deref().and_then(inner) {
            Some(N::AStar(_)) => Columns::All,
            Some(N::List(l)) => Columns::These(
                l.items
                    .iter()
                    .filter_map(string)
                    .map(str::to_string)
                    .collect(),
            ),
            _ => {
                let e = format!(
                    "argument to option \"{}\" must be a list of column names",
                    self.d.defname
                );
                return Err(self.at(invalid(e)));
            }
        };
        Ok(())
    }

    /// The one of `choices` that the option names, in any case.
    fn choice(&self, option: &str, choices: [&str; 2]) -> SqlResult<bool> {
        let s = text(self.d)?;
        let is = |c: &str| s.eq_ignore_ascii_case(c);
        match choices.map(is) {
            [true, _] => Ok(false),
            [_, true] => Ok(true),
            _ => Err(self.at(invalid(format!("COPY {option} \"{s}\" not recognized")))),
        }
    }
}

impl Given {
    fn read(&mut self, sql: &str, d: &DefElem, from: bool) -> SqlResult<()> {
        let once = Once { sql, d };
        match &*d.defname {
            "format" => once.set(&mut self.format, || match &*text(d)? {
                "text" => Ok(CopyFormat::Text),
                "csv" => Ok(CopyFormat::Csv),
                "binary" => Ok(CopyFormat::Binary),
                other => {
                    let e = format!("COPY format \"{other}\" not recognized");
                    Err(once.at(invalid(e)))
                }
            }),
            "freeze" => once.set(&mut self.freeze, || flag(d)),
            "delimiter" => once.set(&mut self.delimiter, || text(d)),
            "null" => once.set(&mut self.null, || text(d)),
            "default" => once.set(&mut self.default, || text(d)),
            "header" => once.set(&mut self.header, || header(d, from)),
            "quote" => once.set(&mut self.quote, || text(d)),
            "escape" => once.set(&mut self.escape, || text(d)),
            "force_quote" => once.columns(&mut self.force_quote),
            "force_not_null" => once.columns(&mut self.force_not_null),
            "force_null" => once.columns(&mut self.force_null),
            "convert_selectively" => once.columns(&mut self.selected),
            "encoding" => once.set(&mut self.encoding, || {
                encoding_number(&text(d)?).ok_or_else(|| {
                    let e = "argument to option \"encoding\" must be a valid encoding name";
                    once.at(invalid(e))
                })
            }),
            "on_error" => once.set(&mut self.skips_errors, || {
                // Its value is read first, though it is not needed to refuse it.
                text(d)?;
                if !from {
                    let e = "COPY ON_ERROR cannot be used with COPY TO";
                    return Err(once.at(invalid(e)));
                }
                once.choice("ON_ERROR", ["stop", "ignore"])
            }),
            "log_verbosity" => once.set(&mut self.verbose, || {
                once.choice("LOG_VERBOSITY", ["default", "verbose"])
            }),
            other => {
                let e = format!("option \"{other}\" not recognized");
                Err(once.at(error(SqlState::SYNTAX_ERROR, e)))
            }
        }
    }

    /// Fills in the rest and checks that all go together, in Postgres's order.
    fn finish(self, from: bool) -> SqlResult<CopyOptions> {
        let format = self.format.unwrap_or_default();
        let (csv, binary) = (format == CopyFormat::Csv, format == CopyFormat::Binary);
        let refuse = |is: bool, e: SqlError| if is { Err(e) } else { Ok(()) };
        let syntax = |e: &str| error(SqlState::SYNTAX_ERROR, e);
        for (given, option) in [
            (self.delimiter.is_some(), "DELIMITER"),
            (self.null.is_some(), "NULL"),
            (self.default.is_some(), "DEFAULT"),
        ] {
            let e = format!("cannot specify {option} in BINARY mode");
            refuse(binary && given, syntax(&e))?;
        }
        let skips_errors = self.skips_errors.unwrap_or(false);
        let e = "only ON_ERROR STOP is allowed in BINARY mode";
        refuse(binary && skips_errors, syntax(e))?;

        let delimiter = self.delimiter;
        let delimiter = delimiter.unwrap_or_else(|| if csv { "," } else { "\t" }.to_string());
        let null = self.null;
        let null = null.unwrap_or_else(|| if csv { "" } else { "\\N" }.to_string());
        let ends_line = |s: &str| s.contains(['\r', '\n']);
        let &[separator] = delimiter.as_bytes() else {
            let e = "COPY delimiter must be a single one-byte character";
            return Err(unsupported(e));
        };
        let e = "COPY delimiter cannot be newline or carriage return";
        refuse(ends_line(&delimiter), invalid(e))?;
        let e = "COPY null representation cannot use newline or carriage return";
        refuse(ends_line(&null), invalid(e))?;
        let e = "COPY default representation cannot use newline or carriage return";
        refuse(self.default.as_deref().is_some_and(ends_line), invalid(e))?;
        let unsafe_one = matches!(separator, b'\\' | b'.' | b'a'..=b'z' | b'0'..=b'9');
        let e = format!("COPY delimiter cannot be \"{delimiter}\"");
        refuse(!csv && unsafe_one, invalid(e))?;
        let header = self.header.unwrap_or_default();
        let e = "cannot specify HEADER in BINARY mode";
        refuse(binary && header != Header::None, unsupported(e))?;

        let csv_only = |given: bool, option: &str| {
            let e = format!("COPY {option} requires CSV mode");
            refuse(!csv && given, unsupported(e))
        };
        let one = |s: &str, option: &str| match s.as_bytes() {
            &[c] => Ok(c),
            _ => {
                let e = format!("COPY {option} must be a single one-byte character");
                Err(unsupported(e))
            }
        };
        csv_only(self.quote.is_some(), "QUOTE")?;
        let quote_text = self.quote.as_deref().unwrap_or("\"");
        let quote = one(quote_text, "quote")?;
        let e = "COPY delimiter and quote must be different";
        refuse(csv && separator == quote, invalid(e))?;
        csv_only(self.escape.is_some(), "ESCAPE")?;
        let escape = one(self.escape.as_deref().unwrap_or(quote_text), "escape")?;

        let not_with = |given: bool, option: &str, way: &str| {
            let e = format!("COPY {option} cannot be used with {way}");
            refuse(given, invalid(e))
        };
        let given = |c: &Columns| *c != Columns::None;
        csv_only(given(&self.force_quote), "FORCE_QUOTE")?;
        let e = "COPY FORCE_QUOTE cannot be used with COPY FROM";
        refuse(from && given(&self.force_quote), unsupported(e))?;
        csv_only(given(&self.force_not_null), "FORCE_NOT_NULL")?;
        let is = !from && given(&self.force_not_null);
        not_with(is, "FORCE_NOT_NULL", "COPY TO")?;
        csv_only(given(&self.force_null), "FORCE_NULL")?;
        not_with(!from && given(&self.force_null), "FORCE_NULL", "COPY TO")?;

        let clash = |c: u8, s: &str| s.as_bytes().contains(&c);
        let has_separator = |option| {
            format!("COPY delimiter character must not appear in the {option} specification")
        };
        let has_quote =
            |option| format!("CSV quote character must not appear in the {option} specification");
        refuse(clash(separator, &null), invalid(has_separator("NULL")))?;
        refuse(csv && clash(quote, &null), invalid(has_quote("NULL")))?;
        not_with(!from && self.freeze == Some(true), "FREEZE", "COPY TO")?;
        if let Some(default) = &self.default {
            let e = "COPY DEFAULT cannot be used with COPY TO";
            refuse(!from, unsupported(e))?;
            let e = has_separator("DEFAULT");
            refuse(clash(separator, default), unsupported(e))?;
            let e = has_quote("DEFAULT");
            refuse(csv && clash(quote, default), unsupported(e))?;
            let e = "NULL specification and DEFAULT specification cannot be the same";
            refuse(*default == null, unsupported(e))?;
        }
        // UTF8, or bytes that are taken for it.
        if self.selected != Columns::None {
            return Err(SqlError::unsupported("COPY's option convert_selectively"));
        }
        if self.encoding.is_some_and(|e| !matches!(e, 0 | 6)) {
            return Err(SqlError::unsupported("COPY in an encoding but UTF8"));
        }
        Ok(CopyOptions {
            format,
            delimiter: separator,
            null,
            default: self.default,
            header,
            quote,
            escape,
            force_quote: self.force_quote,
            force_not_null: self.force_not_null,
            force_null: self.force_null,
            skips_errors,
            verbose: self.verbose.unwrap_or(false),
        })
    }
}

pub(super) fn options(sql: &str, c: &CopyStmt) -> SqlResult<CopyOptions> {
    let mut given = Given::default();
    for n in &c.options {
        let Some(N::DefElem(d)) = inner(n) else {
            return Err(SqlError::internal("a COPY option of another kind"));
        };
        given.read(sql, d, c.is_from)?;
    }
    given.finish(c.is_from)
}
