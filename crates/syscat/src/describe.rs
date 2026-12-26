//! What the functions of `pg_proc` say of objects: whether a name finds them (`namespace.c`), their
//! definitions (`ruleutils.c`), comments and types (`format_type.c`).

use std::collections::BTreeMap;
use std::sync::OnceLock;

use pscale_exec::error::{ExecError, Result};
use pscale_exec::scalar::Style;
use pscale_exec::scalar::regs::Names;
use pscale_exec::types::array::{self, Dim};
use pscale_exec::types::{Datum, TypeKind};
use pscale_sql::types::{self, SqlType};

use crate::files;
use crate::fixed::DATABASE;
use crate::names::Path;
use crate::objects::{self, Objects, PG_CATALOG};
use crate::tables::{self, FIRST_OWN};
use crate::tsv::unescape;

mod divided;
mod exprs;
mod foreign;
mod functions;
mod indexes;
mod rules;
mod views;

pub(crate) use exprs::{Tree, inner};

fn text(s: String) -> Datum {
    Datum::Text(s.into())
}

/// Column `column` of a recorded table of texts by their objects' numbers.
fn recorded(
    (file, column): (&'static str, &'static str),
    all: &'static OnceLock<Texts>,
    oid: u32,
) -> Option<&'static str> {
    let all = all.get_or_init(|| {
        let (f, rows) = files::rows(file);
        let [oid, text] = ["oid", column].map(|c| f.column(c));
        rows.filter_map(|r| Some((r.number(oid), unescape(r.text(text))?.into())))
            .collect()
    });
    all.get(&oid).map(|s| &**s)
}

type Texts = BTreeMap<u32, Box<str>>;

/// The comment on an object, or on its column `sub`: `pg_description`. Without the catalog that it
/// is in, the first of any.
fn comment(oid: u32, class: Option<u32>, sub: i32) -> Option<&'static str> {
    static ALL: OnceLock<BTreeMap<(u32, u32, i32), Box<str>>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        let (f, rows) = files::rows("pg_description");
        let names = ["objoid", "classoid", "objsubid", "description"];
        let [oid, class, sub, text] = names.map(|c| f.column(c));
        rows.filter_map(|r| {
            let at = (r.number(oid), r.number(class), r.number(sub) as i32);
            Some((at, unescape(r.text(text))?.into()))
        })
        .collect()
    });
    match class {
        Some(class) => all.get(&(oid, class, sub)).map(|s| &**s),
        None => {
            let mut of = all.range((oid, 0, 0)..=(oid, u32::MAX, i32::MAX));
            of.find(|(at, _)| at.2 == sub).map(|(_, s)| &**s)
        }
    }
}

/// What a statement may do to the system view `oid`, by the bits of its number, and the columns
/// that it may set.
fn updatable(oid: u32) -> Option<(i32, &'static str)> {
    static EVENTS: OnceLock<Texts> = OnceLock::new();
    static COLUMNS: OnceLock<Texts> = OnceLock::new();
    let events = recorded(("views", "events"), &EVENTS, oid)?;
    let columns = recorded(("views", "updatable"), &COLUMNS, oid);
    Some((events.parse().ok()?, columns.unwrap_or_default()))
}

/// The system table that is called `name`.
fn catalog(name: &str) -> Option<u32> {
    let mut all = objects::relations().named(name);
    all.find(|o| o.schema == PG_CATALOG).map(|o| o.oid)
}

impl Path {
    /// [`comment`], or what the database has in its place.
    fn comment(&self, oid: u32, class: Option<u32>, sub: i32) -> Option<String> {
        let own = self.directory.seen();
        let own = own.as_deref().and_then(|c| match class {
            Some(class) => c.comment(class, oid, sub),
            None => {
                let mut all = c.comments_on(oid);
                all.find(|((class, at), _)| *class != DATABASE && *at == sub)
                    .map(|c| c.1)
            }
        });
        match own {
            Some(own) => own.map(str::to_string),
            None => comment(oid, class, sub).map(str::to_string),
        }
    }

    /// The function `oid` over arguments of which none is null, but for `format_type`'s.
    pub(crate) fn describe(&self, oid: u32, args: &[Datum], style: &Style) -> Result<Datum> {
        // The object it is about.
        let of = match args.first() {
            Some(Datum::Oid(v)) => *v,
            Some(Datum::Word(_, v)) => *v as u32,
            _ => 0,
        };
        let sub = match args.get(1) {
            Some(Datum::Int4(n)) => *n,
            _ => 0,
        };
        let class = || match args.get(1) {
            Some(Datum::Text(name)) => catalog(name),
            _ => None,
        };
        let pretty = |at: usize| matches!(args.get(at), Some(Datum::Bool(true)));
        let some = |s: Option<String>| Ok(s.map_or(Datum::Null, text));
        let copied = |s: Option<&str>| Ok(s.map_or(Datum::Null, |s| Datum::Text(s.into())));
        let visible = |all: &Objects, by_arguments: bool| {
            let o = all.get(of);
            let is = o.map(|o| self.is_visible(all, o, by_arguments));
            Ok(is.map_or(Datum::Null, Datum::Bool))
        };
        match oid {
            2080 => Ok(self.type_is_visible(of).map_or(Datum::Null, Datum::Bool)),
            2079 => {
                let mut found = Datum::Null;
                let directory = &self.directory;
                directory.named_relation(of, &self.schemas(), |_, _, is| found = Datum::Bool(is));
                Ok(found)
            }
            2081 => visible(objects::functions(), true),
            2082 => visible(objects::operators(), true),
            2083 => visible(objects::classes(), true),
            3829 => visible(objects::families(), true),
            3815 => visible(objects::collations(), false),
            2093 => visible(objects::conversions(), false),
            3758 => visible(objects::configs(), false),
            3757 => visible(objects::dictionaries(), false),
            3756 => visible(objects::parsers(), false),
            3768 => visible(objects::templates(), false),
            1081 => some(match args {
                [Datum::Null, ..] => None,
                [_, Datum::Null] => Some(self.format_type(of, None)),
                _ => Some(self.format_type(of, Some(sub))),
            }),
            1216 => some(self.comment(of, catalog("pg_class"), sub)),
            1348 => some(self.comment(of, None, 0)),
            1215 | 1993 => {
                let class = class().filter(|c| (*c == DATABASE) == (oid == 1993));
                some(class.and_then(|c| self.comment(of, Some(c), 0)))
            }
            1387 | 2508 => some(self.constraint(of, style, pretty(1))?),
            1716 | 2509 => match args {
                [Datum::Text(tree), Datum::Oid(of), ..] => {
                    some(self.expression(tree, *of, style, pretty(2))?)
                }
                _ => Ok(Datum::Null),
            },
            2162 => some(self.function_arguments(of, true)),
            2232 => some(self.function_arguments(of, false)),
            3808 => copied(functions::default_of(of, sub)),
            2165 => some(self.function_result(of)),
            1573 | 2504 => self.rule(of, pretty(1), style),
            2098 => some(self.function_definition(of)?),
            1643 => some(self.index(of, 0, false)),
            2507 => some(self.index(of, sub, pretty(2))),
            3352 => some(self.partition_key(of)),
            3408 => some(self.partition_constraint(of)),
            3424 => Ok(self.divided_root(of).map_or(Datum::Null, divided::regclass)),
            // Nothing has extended statistics or triggers.
            3415 | 6174 | 1662 | 2730 | 3403 => Ok(Datum::Null),
            1642 => Ok(text(match self.role_name(of) {
                Some(name) => name.to_string(),
                None => format!("unknown (OID={of})"),
            })),
            1641 | 2506 | 3159 => self.view(of, args.get(1..).unwrap_or_default(), style),
            1640 | 2505 => match args.first() {
                Some(Datum::Text(name)) => {
                    self.view(self.find(TypeKind::Regclass, name)?, &args[1..], style)
                }
                _ => Ok(Datum::Null),
            },
            6121 => {
                let own = self.directory.seen();
                let own = own.filter(|c| of >= FIRST_OWN && c.relation_name(of).is_some());
                Ok(match own {
                    Some(c) => Datum::Bool(c.by_id(of).is_some()),
                    None if objects::relations().get(of).is_some() => Datum::Bool(false),
                    None => Datum::Null,
                })
            }
            // What `format_type` says of an interval behind its name.
            12423 => Ok(match (of, sub) {
                (types::INTERVAL, 0..) => {
                    let shown = self.format_type(of, Some(sub));
                    let fields = shown.split_once(' ');
                    fields.map_or(Datum::Null, |f| text(f.1.to_uppercase()))
                }
                _ => Datum::Null,
            }),
            12413 => {
                let column = match args.get(1) {
                    Some(Datum::Int2(n)) => *n,
                    _ => 0,
                };
                let at = self.index_position(of, column);
                Ok(at.map_or(Datum::Null, Datum::Int4))
            }
            // An `UPDATE`, an `INSERT` and a `DELETE`, by their numbers' bits.
            3842 => Ok(Datum::Int4(match updatable(of) {
                Some((events, _)) => events,
                None if self.is_filled(of) => 0,
                None if self.is_table(of) => 4 | 8 | 16,
                None => {
                    let may = self.updatable(of, None)?;
                    [(4 | 8, may.writes), (16, may.deletes)]
                        .iter()
                        .map(|(bits, is)| if *is { *bits } else { 0 })
                        .sum()
                }
            })),
            3843 => {
                let column = match args.get(1) {
                    Some(Datum::Int2(n)) => *n,
                    _ => 0,
                };
                Ok(Datum::Bool(match updatable(of) {
                    Some((_, columns)) => columns.split(' ').any(|c| c.parse() == Ok(column)),
                    None if column <= 0 || self.is_filled(of) => false,
                    None if self.is_table(of) => true,
                    None => {
                        let may = self.updatable(of, Some(column as usize - 1))?;
                        may.writes && may.deletes
                    }
                }))
            }
            1403 => self.current_schemas(matches!(args.first(), Some(Datum::Bool(true)))),
            _ => {
                let other = self.may(oid, args);
                other.unwrap_or_else(|| Err(ExecError::unsupported(format!("function {oid}"))))
            }
        }
    }

    /// Whether `oid` is a materialized view, which only `REFRESH` writes.
    fn is_filled(&self, oid: u32) -> bool {
        let seen = self.directory.seen();
        seen.is_some_and(|c| c.by_id(oid).is_some_and(|t| t.def.is_materialized()))
    }

    /// Whether `oid` is a table, and no index or view.
    fn is_table(&self, oid: u32) -> bool {
        let own = || {
            self.directory
                .seen()
                .is_some_and(|c| c.by_id(oid).is_some())
        };
        tables::by_id(oid.into()).is_some() || own()
    }

    /// `current_schemas`.
    fn current_schemas(&self, implicit: bool) -> Result<Datum> {
        let skipped = usize::from(self.implicit && !implicit);
        let schemas = self.schemas();
        let all = schemas.iter().skip(skipped);
        let names = all.filter_map(|&s| self.directory.schema_name(s));
        let names: Vec<String> = names.collect();
        let len = names.len();
        let mut names = names.into_iter();
        let dims = [Dim {
            len: len as i32,
            lower: 1,
        }];
        let each = |_| {
            let name = names.next();
            Ok::<_, ExecError>(name.map_or(Datum::Null, |n| Datum::Text(n.into())))
        };
        let dims = if len == 0 { &[][..] } else { &dims[..] };
        Ok(Datum::Array(array::build(TypeKind::Name, dims, each)?))
    }

    /// `format_type`, with a modifier or without.
    fn format_type(&self, oid: u32, typmod: Option<i32>) -> String {
        let types = objects::types();
        let mut out = String::new();
        if oid == 0 {
            return "-".to_string();
        }
        let Some(t) = types.get(oid) else {
            match (self.push_type(oid, &mut out), typmod) {
                (false, _) => out.push_str("???"),
                (true, Some(n @ 0..)) => out.push_str(&format!("({n})")),
                _ => {}
            }
            return out;
        };
        let (element, _) = t.element_and_array();
        let plain = if element == 0 { oid } else { element };
        match (plain, typmod) {
            // They mean a length of one by the names the standard has for them.
            (types::BIT, Some(..0)) => out.push_str("\"bit\""),
            (types::BPCHAR, Some(..0)) => out.push_str("bpchar"),
            (
                types::BIT
                | types::VARBIT
                | types::BPCHAR
                | types::VARCHAR
                | types::NUMERIC
                | types::TIME
                | types::TIMETZ
                | types::TIMESTAMP
                | types::TIMESTAMPTZ
                | types::INTERVAL,
                Some(n @ 0..),
            ) => out.push_str(&types::type_name_with_typmod(SqlType::with_typmod(
                plain, n,
            ))),
            (_, typmod) => {
                self.push_type(plain, &mut out);
                // Those that the grammar has a name of its own for take none.
                let takes = !matches!(
                    TypeKind::of_oid(plain),
                    Some(
                        TypeKind::Bool
                            | TypeKind::Int2
                            | TypeKind::Int4
                            | TypeKind::Int8
                            | TypeKind::Float4
                            | TypeKind::Float8
                            | TypeKind::Json
                    )
                );
                if let Some(n @ 0..) = typmod
                    && takes
                {
                    out.push_str(&format!("({n})"));
                }
            }
        }
        if element != 0 {
            out.push_str("[]");
        }
        out
    }
}
