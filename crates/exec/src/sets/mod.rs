//! Functions that give a set of rows: `generate_series`, `unnest` and their
//! kin, run by [`crate::ops`]'s `Expand`.
//!
//! A call starts once for each row of its input and then
//! fills columns some rows at a time, so a set of any length
//! takes no memory beyond a batch.

mod acl;
mod documents;
mod items;
mod matches;
mod members;
mod options;
mod populate;
mod records;
mod search;
mod series;
mod told;
mod zones;

use crate::batch::Column;
use crate::error::{ExecError, Result};
use crate::scalar::eval::Env;
use crate::types::array::ArrayRef;
use crate::types::{Datum, SqlType, TypeKind};

pub(crate) use documents::Paths;
pub(crate) use items::valid;
use matches::Found;
use members::At;
pub use members::{Members, Part};
pub use records::Records;
pub use search::Search;
use series::{Ints, Numbers, Times};
pub use told::{Row, Told};

/// A function that gives a set of rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetFunc {
    /// One row of its arguments: any function that gives one value, in `FROM`.
    Row,
    /// `generate_series` over this kind.
    Series(TypeKind),
    /// `generate_subscripts`.
    Subscripts,
    /// `unnest`.
    Unnest,
    /// `information_schema._pg_expandarray`: `unnest` with a number beside each element.
    Numbered,
    /// `regexp_matches`.
    Matches,
    /// `regexp_split_to_table`.
    Split,
    /// `jsonb_path_query`, or `jsonb_path_query_tz`, which is `zoned`.
    PathQuery {
        /// Whether it may use the time zone of the session.
        zoned: bool,
    },
    /// `json_each`, `json_array_elements`, `json_object_keys` and their kin.
    Members(Members),
    /// `json_to_record`, `json_to_recordset` and their kin. Its second
    /// argument is the names of the columns.
    Records(Records),
    /// `ts_parse` and its kin, and `unnest` of a `tsvector`.
    Search(Search),
    /// `aclexplode`.
    Rights,
    /// `pg_options_to_table`.
    Options,
    /// `pg_timezone_names`.
    ZoneNames,
    /// `pg_timezone_abbrevs`.
    ZoneAbbrevs,
    /// `pg_show_all_settings` and others that tell of the server.
    Told(Told),
}

/// What a set's function reads of the row it is called for.
#[derive(Clone, Copy)]
pub(crate) struct Args<'a> {
    /// One column for each argument.
    pub columns: &'a [Column],
    /// The row.
    pub row: usize,
}

impl Args<'_> {
    fn get(&self, i: usize) -> Datum {
        self.columns[i].datum(self.row)
    }
}

impl SetFunc {
    /// The function with this `pg_proc` OID.
    pub fn by_oid(oid: u32) -> Option<SetFunc> {
        Some(match oid {
            1066 | 1067 => SetFunc::Series(TypeKind::Int4),
            1068 | 1069 => SetFunc::Series(TypeKind::Int8),
            3259 | 3260 => SetFunc::Series(TypeKind::Numeric),
            938 => SetFunc::Series(TypeKind::Timestamp),
            939 | 6274 => SetFunc::Series(TypeKind::TimestampTz),
            1191 | 1192 => SetFunc::Subscripts,
            2331 => SetFunc::Unnest,
            12412 => SetFunc::Numbered,
            2763 | 2764 => SetFunc::Matches,
            2765 | 2766 => SetFunc::Split,
            4006 => SetFunc::PathQuery { zoned: false },
            1179 => SetFunc::PathQuery { zoned: true },
            2289 => SetFunc::Options,
            1689 => SetFunc::Rights,
            2856 => SetFunc::ZoneNames,
            2599 => SetFunc::ZoneAbbrevs,
            _ => {
                let members = Members::by_oid(oid).map(SetFunc::Members);
                let records = || Records::by_oid(oid).map(SetFunc::Records);
                let search = || Search::by_oid(oid).map(SetFunc::Search);
                let told = || Told::by_oid(oid).map(SetFunc::Told);
                return members.or_else(records).or_else(search).or_else(told);
            }
        })
    }

    /// The columns that the function gives names, which it does if they are
    /// more than one. The first of [`SetFunc::Numbered`] has the type of the array's elements,
    /// whatever is said here.
    pub fn columns(self) -> &'static [(&'static str, SqlType)] {
        match self {
            SetFunc::Options => &options::COLUMNS,
            SetFunc::Numbered => &items::NUMBERED,
            SetFunc::Rights => &acl::COLUMNS,
            SetFunc::ZoneNames => &zones::NAMES,
            SetFunc::ZoneAbbrevs => &zones::ABBREVS,
            SetFunc::Members(m) => m.columns(),
            SetFunc::Search(s) => s.columns(),
            SetFunc::Told(t) => t.columns(),
            _ => &[],
        }
    }

    /// Whether it takes `args` and gives `cols`.
    pub fn takes(self, args: &[SqlType], cols: &[SqlType]) -> bool {
        let same = |a: &SqlType, b: &SqlType| {
            a.same_kind(*b) || (a.kind.is_string() && b.kind.is_string())
        };
        let kinds: Vec<TypeKind> = args.iter().map(|a| a.kind).collect();
        let one = |k: TypeKind| cols.len() == 1 && cols[0].kind == k;
        match self {
            SetFunc::Row => {
                args.len() == cols.len() && args.iter().zip(cols).all(|(a, b)| same(a, b))
            }
            SetFunc::Series(k @ (TypeKind::Timestamp | TypeKind::TimestampTz)) => {
                let zone = k == TypeKind::TimestampTz && kinds.len() == 4;
                kinds.starts_with(&[k, k, TypeKind::Interval])
                    && (kinds.len() == 3 || zone && kinds[3].is_string())
                    && one(k)
            }
            SetFunc::Series(k) => {
                (2..=3).contains(&kinds.len()) && kinds.iter().all(|a| *a == k) && one(k)
            }
            SetFunc::Subscripts => {
                let rest = [TypeKind::Int4, TypeKind::Bool];
                (2..=3).contains(&kinds.len())
                    && matches!(kinds[0], TypeKind::Array(_))
                    && rest.starts_with(&kinds[1..])
                    && one(TypeKind::Int4)
            }
            SetFunc::Unnest => {
                let element = kinds.first().and_then(|k| k.element());
                kinds.len() == 1
                    && cols.len() == 1
                    && element.is_some_and(|e| same(&SqlType::of(e), &cols[0]))
            }
            SetFunc::Numbered => {
                let element = kinds.first().and_then(|k| k.element());
                kinds.len() == 1
                    && cols.len() == 2
                    && element.is_some_and(|e| same(&SqlType::of(e), &cols[0]))
                    && cols[1].kind == TypeKind::Int4
            }
            SetFunc::Matches | SetFunc::Split => {
                let text = kinds
                    .iter()
                    .all(|k| k.is_string() && *k != TypeKind::Bpchar);
                let gives = match self {
                    SetFunc::Matches => TypeKind::Text.array(),
                    _ => Some(TypeKind::Text),
                };
                (2..=3).contains(&kinds.len()) && text && gives.is_some_and(one)
            }
            SetFunc::PathQuery { .. } => {
                use TypeKind::{Bool, JsonPath, Jsonb};
                kinds == [Jsonb, JsonPath, Jsonb, Bool] && one(Jsonb)
            }
            SetFunc::Members(m) => {
                let cols: Vec<TypeKind> = cols.iter().map(|c| c.kind).collect();
                m.takes(&kinds, &cols)
            }
            SetFunc::Records(r) => r.takes(&kinds) && !cols.is_empty(),
            SetFunc::Options
            | SetFunc::Rights
            | SetFunc::ZoneNames
            | SetFunc::ZoneAbbrevs
            | SetFunc::Told(_)
            | SetFunc::Search(_) => {
                let own = self.columns();
                let given = match self {
                    SetFunc::Options => TypeKind::Text.array(),
                    SetFunc::Rights => TypeKind::AclItem.array(),
                    _ => None,
                };
                let takes = match self {
                    SetFunc::Search(s) => s.takes(&kinds),
                    SetFunc::Told(t) => t.takes(&kinds),
                    _ => kinds.iter().copied().eq(given),
                };
                takes
                    && own.len() == cols.len()
                    && own.iter().zip(cols).all(|((_, a), b)| same(a, b))
            }
        }
    }

    /// The set for one row of arguments: empty if any is null, as nearly every
    /// one of these functions is strict. `paths` is left to the
    /// function's next rows, and holds what [`Gen::Values`] gives.
    pub(crate) fn start(self, args: Args<'_>, paths: &mut Paths, env: &Env<'_>) -> Result<Gen> {
        let strict = match self {
            SetFunc::Row => false,
            SetFunc::Told(t) => t.is_strict(),
            _ => true,
        };
        if strict && args.columns.iter().any(|c| !c.is_valid(args.row)) {
            // One record of nothing is one of nulls.
            let is_one = match self {
                SetFunc::Records(r) => !r.set,
                SetFunc::Told(t) => t.is_one(),
                _ => false,
            };
            return Ok(if is_one { Gen::NoRecord } else { Gen::Done });
        }
        Ok(match self {
            SetFunc::Row => Gen::Row,
            SetFunc::Series(TypeKind::Numeric) => Gen::Numbers(Numbers::new(args)?),
            SetFunc::Series(k @ (TypeKind::Timestamp | TypeKind::TimestampTz)) => {
                series::times(k, args, env)?
            }
            SetFunc::Series(_) => Gen::Ints(Ints::new(args)?),
            SetFunc::Subscripts => items::subscripts(args),
            SetFunc::Unnest | SetFunc::Numbered => {
                let array = ArrayRef::of(args.columns[0].values.bytes(args.row));
                match array.len() {
                    0 => Gen::Done,
                    end => Gen::Items { at: 0, end },
                }
            }
            SetFunc::Matches => Gen::Matches(Found::new(args, false)?),
            SetFunc::Split => Gen::Split(Found::new(args, true)?),
            SetFunc::PathQuery { zoned } => {
                let end = paths.find(args, zoned, env)?;
                Gen::Values { at: 0, end }
            }
            SetFunc::Members(m) => Gen::Members(m, m.start(args)?),
            SetFunc::Records(r) => Gen::Records(r, r.start(args)?),
            SetFunc::Search(s) => s.start(args, env)?.map_or(Gen::Done, Gen::Search),
            SetFunc::Options => Gen::Options(0),
            SetFunc::Rights => Gen::Rights(acl::At::default()),
            SetFunc::ZoneNames => Gen::ZoneNames(0),
            SetFunc::ZoneAbbrevs => Gen::ZoneAbbrevs(0),
            SetFunc::Told(t) => Gen::Told(t.rows(args, env)?),
        })
    }
}

/// How far a set has come.
#[derive(Debug)]
pub(crate) enum Gen {
    /// All of its rows are given.
    Done,
    /// The arguments are to be given.
    Row,
    Ints(Ints),
    Numbers(Numbers),
    Times(Times),
    /// The elements of the array that is its argument.
    Items {
        at: usize,
        end: usize,
    },
    /// The matches of a pattern.
    Matches(Found),
    /// What is between them.
    Split(Found),
    /// The values that [`Paths`] has.
    Values {
        at: usize,
        end: usize,
    },
    /// The members of the document that is the argument.
    Members(Members, At),
    /// A record for each object in it.
    Records(Records, At),
    /// The one of nulls.
    NoRecord,
    Search(search::Rest),
    Options(usize),
    Rights(acl::At),
    ZoneNames(usize),
    ZoneAbbrevs(usize),
    /// Rows that are made already.
    Told(std::vec::IntoIter<Row>),
}

impl Gen {
    /// Appends up to `room` rows to `out` and returns how many: fewer than
    /// `room` only at the set's end. `args` are those it started with. A row
    /// that fails ends the set; its error goes to `failed`, to be raised once
    /// the rows before it have been read.
    pub(crate) fn fill(
        &mut self,
        args: Args<'_>,
        paths: &mut Paths,
        out: &mut [Column],
        room: usize,
        env: &Env<'_>,
        failed: &mut Option<ExecError>,
    ) -> Result<usize> {
        let n = match self {
            Gen::Done => return Ok(0),
            Gen::Row if room == 0 => 0,
            Gen::Row => {
                for (c, a) in out.iter_mut().zip(args.columns) {
                    c.extend_from(a, crate::batch::Sel::Some(&[args.row as u32]))?;
                }
                *self = Gen::Done;
                return Ok(1);
            }
            Gen::Ints(s) => s.fill(&mut out[0], room),
            Gen::Numbers(s) => s.fill(&mut out[0], room, failed),
            Gen::Times(s) => s.fill(&mut out[0], room, failed),
            Gen::Items { at, end } => {
                let n = room.min(*end - *at);
                let array = ArrayRef::of(args.columns[0].values.bytes(args.row));
                items::extend(&mut out[0], &array, *at..*at + n)?;
                if let Some(numbers) = out.get_mut(1) {
                    let mut all = *at..*at + n;
                    all.try_for_each(|i| numbers.push(&Datum::Int4(i as i32 + 1)))?;
                }
                *at += n;
                n
            }
            Gen::Matches(f) => f.matches(args, &mut out[0], room, env)?,
            Gen::Split(f) => f.parts(args, &mut out[0], room, env)?,
            Gen::Values { at, end } => {
                let to = *at + room.min(*end - *at);
                paths.fill((*at, to), &mut out[0], env)?;
                to - std::mem::replace(at, to)
            }
            Gen::Members(m, at) => m.fill(at, args, out, room, env)?,
            Gen::Records(r, at) => {
                let had = out.first().map_or(0, Column::len);
                match r.fill(at, args, &mut paths.fields, out, room, env) {
                    Ok(n) => n,
                    // Postgres makes the whole set before it gives a row.
                    Err(e) => {
                        out.iter_mut().for_each(|c| c.truncate(had));
                        *failed = Some(e);
                        0
                    }
                }
            }
            Gen::NoRecord if room == 0 => 0,
            Gen::NoRecord => {
                out.iter_mut().try_for_each(|c| c.push(&Datum::Null))?;
                *self = Gen::Done;
                return Ok(1);
            }
            Gen::Search(rest) => rest.fill(args, out, room, env)?,
            Gen::Options(at) => options::fill(at, args, out, room)?,
            Gen::Rights(at) => acl::fill(at, args, out, room, env)?,
            Gen::ZoneNames(at) => zones::names(at, out, room, env)?,
            Gen::ZoneAbbrevs(at) => zones::abbrevs(at, out, room, env)?,
            Gen::Told(rest) => told::fill(rest, out, room)?,
        };
        if n < room {
            *self = Gen::Done;
        }
        Ok(n)
    }
}
