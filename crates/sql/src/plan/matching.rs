//! The rows with some words by a search index: a condition `tsvector @@ tsquery` on a column that `gin`
//! has, or on `to_tsvector` of one, with the configuration that the index has.

use std::collections::BTreeMap;

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{Match, PhysicalPlan as P, WordsRef};
use pscale_exec::scalar::search::config_oid;
use pscale_exec::types::{Datum, Field, TypeKind};

use super::nearest::leaf;
use super::paths::fixed;
use crate::catalog::TableDef;
use crate::search::{Holds, TO_TSVECTOR, configuration};

/// The search indexes over words of each table that the plan scans, by table id.
pub(crate) type Words = BTreeMap<u64, Vec<WordsRef>>;

/// `ts_match_vq` and `ts_match_qv`: `tsvector @@ tsquery` and the other way about.
pub(crate) const FINDS: u32 = 3634;
const IS_FOUND: u32 = 3635;

/// Those of `table`.
pub(super) fn of(table: &TableDef) -> Vec<WordsRef> {
    let words = table.searches.iter().filter_map(|i| {
        let Holds::Lexemes(config) = i.holds else {
            return None;
        };
        Some(WordsRef {
            id: u64::from(i.id),
            name: i.name.clone(),
            column: *i.columns.first()?,
            config,
        })
    });
    words.collect()
}

/// `p`, what is made of the rows of one table that have some words, by an index that finds those. `path` gives
/// a plan the paths that other indexes allow. None where one of them finds a single row.
pub(super) fn matching(p: &P, words: &Words, path: impl FnOnce(P) -> P) -> Option<P> {
    if words.is_empty() {
        return None;
    }
    let mut scan = p;
    let way = loop {
        // Some rows may be read by two paths.
        if p_is_volatile(scan) {
            return None;
        }
        scan = match scan {
            P::SeqScan { table, filter, .. } => {
                break finds(filter.as_ref()?, words.get(&table.id)?, &table.columns)?;
            }
            P::Filter { input, .. }
            | P::Project { input, .. }
            | P::Expand { input, .. }
            | P::HashAggregate { input, .. }
            | P::Sort { input, .. }
            | P::Limit { input, .. } => input,
            _ => return None,
        };
    };
    let path = path(p.clone());
    let bounded = match leaf(&path) {
        P::PkGet { .. } => return None,
        P::IndexProbe { .. } => true,
        // The primary key's is the table, and to count its rows is to read them.
        P::IndexScan { index, lo, hi, .. } => index.id != 0 && (lo.is_some() || hi.is_some()),
        _ => false,
    };
    let path = (path != *p).then(|| Box::new(path));
    let exact = way.is_exact().then(|| {
        let mut exact = Box::new(p.clone());
        way.leave(&mut exact);
        exact
    });
    Some(P::Matching {
        input: Box::new(p.clone()),
        path,
        exact,
        bounded,
        any: way.any,
    })
}

/// Whether `p` itself, not what is below it, calls a volatile function.
fn p_is_volatile(p: &P) -> bool {
    p.exprs().into_iter().any(X::is_volatile)
}

/// What finds all rows for which a condition is true.
struct Way {
    any: Vec<Match>,
    /// The parts of the condition, by number, that say nothing else.
    said: Vec<usize>,
    /// How many parts it has.
    parts: usize,
}

impl Way {
    fn is_whole(&self) -> bool {
        self.said.len() == self.parts
    }

    /// Whether some part need not be looked at in rows that are found exactly.
    fn is_exact(&self) -> bool {
        !self.said.is_empty()
    }

    /// Takes the parts out of the filter of the scan below `p`.
    fn leave(&self, p: &mut P) {
        match p {
            P::SeqScan { filter, .. } => {
                if let Some(X::And(all)) = filter
                    && !self.is_whole()
                {
                    let mut at = 0..;
                    all.retain(|_| at.next().is_some_and(|at| !self.said.contains(&at)));
                    if all.len() == 1 {
                        *filter = all.pop();
                    }
                } else {
                    *filter = None;
                }
            }
            P::Filter { input, .. }
            | P::Project { input, .. }
            | P::Expand { input, .. }
            | P::HashAggregate { input, .. }
            | P::Sort { input, .. }
            | P::Limit { input, .. } => self.leave(input),
            _ => {}
        }
    }
}

/// What finds all rows for which `e` is true; none if the indexes do not.
fn finds(e: &X, words: &[WordsRef], columns: &[Field]) -> Option<Way> {
    match e {
        X::And(all) => {
            // Those of one index are asked together. Of several ways the one with the fewest parts is
            // taken, the first of these.
            let mut ways: Vec<Way> = Vec::new();
            for (at, e) in all.iter().enumerate() {
                let Some(way) = finds(e, words, columns) else {
                    continue;
                };
                let said = way.is_whole().then_some(at);
                if let [m] = &way.any[..]
                    && let Some((same, before)) = ways.iter_mut().find_map(|w| match &mut w.any[..]
                    {
                        [w1] if w1.index == m.index => Some((w1, &mut w.said)),
                        _ => None,
                    })
                {
                    same.queries.extend(m.queries.iter().cloned());
                    before.extend(said);
                } else {
                    ways.push(Way {
                        any: way.any,
                        said: said.into_iter().collect(),
                        parts: all.len(),
                    });
                }
            }
            ways.into_iter().min_by_key(|w| w.any.len())
        }
        X::Or(any) => {
            let any = any.iter().map(|e| finds(e, words, columns));
            let any = any.collect::<Option<Vec<_>>>()?;
            let is_whole = any.iter().all(Way::is_whole);
            Some(Way {
                any: any.into_iter().flat_map(|w| w.any).collect(),
                said: is_whole.then_some(0).into_iter().collect(),
                parts: 1,
            })
        }
        X::Func { func, args } => {
            let (text, query) = match (func.oid(), &args[..]) {
                (FINDS, [text, query]) | (IS_FOUND, [query, text]) => (text, query),
                _ => return None,
            };
            let (column, config) = read(text, columns)?;
            let serves = |i: &&WordsRef| i.column == column && i.config == config;
            // Postgres takes the one that costs least, which of two alike is either.
            let index = words.iter().filter(serves).min_by_key(|i| i.id)?;
            fixed(query).then(|| {
                let any = vec![Match {
                    index: index.clone(),
                    queries: vec![query.clone()],
                }];
                Way {
                    any,
                    said: vec![0],
                    parts: 1,
                }
            })
        }
        _ => None,
    }
}

/// The column whose words `e` has, and the configuration by which.
fn read(e: &X, columns: &[Field]) -> Option<(usize, Option<u32>)> {
    match e {
        X::Column(c) => Some((*c, None)),
        X::Func { func, args } if TO_TSVECTOR.contains(&func.oid()) => {
            let [config, text] = &args[..] else {
                return None;
            };
            Some((column(text, columns)?, Some(number(config)?)))
        }
        _ => None,
    }
}

/// The number of the configuration that `e` names.
fn number(e: &X) -> Option<u32> {
    let of = |e: &X| match e {
        X::Literal { value, .. } => Some(value.clone()),
        _ => None,
    };
    match e {
        X::Cast { arg, to } if to.kind == TypeKind::Regconfig => match of(arg)? {
            Datum::Text(name) => configuration(&name).map(config_oid),
            _ => None,
        },
        e => match of(e)? {
            Datum::Word(TypeKind::Regconfig, n) => u32::try_from(n).ok(),
            _ => None,
        },
    }
}

/// The column that `e` is, or whose text it is: of a `char(n)` only blanks at the end go, which are no word. The text
/// of a document has more words than `to_tsvector` takes of the document.
fn column(e: &X, columns: &[Field]) -> Option<usize> {
    match e {
        X::Column(c) => Some(*c),
        X::Cast { arg, to } if to.kind == TypeKind::Text => match **arg {
            X::Column(c) => {
                let is_text = matches!(
                    columns.get(c)?.ty.kind,
                    TypeKind::Text | TypeKind::Varchar | TypeKind::Bpchar
                );
                is_text.then_some(c)
            }
            _ => None,
        },
        _ => None,
    }
}
