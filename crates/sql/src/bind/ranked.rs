//! `<@>`, by which pg_textsearch ranks the texts of a column (OQ-93). What a text gets depends on the
//! texts of its whole table: how many have each of the words, and how long they are. That is one value
//! for a statement, or for each row whose words they are, so the operator becomes a function of the text
//! and of a subquery that gives it.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::sync::Arc;

use pscale_exec::plan::{Measure, NearRef, RankRef};
use pscale_exec::scalar::ranked::parts;

use super::target::{same, slots_of};
use super::{Names, Statement};
use crate::catalog::TableDef;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{CastKind, ColId, Expr, Form, Rel, SubqueryKind, Value};
use crate::plan::generic::{for_each_expr, for_each_rel_expr};
use crate::qualified::qualified;
use crate::search::{Holds, SearchIndex, column};
use crate::types::{BM25QUERY, BYTEA, FLOAT8, INT8, Oid, SqlType, TEXT, UNKNOWN};

/// `text <@> text` and `text <@> bm25query`.
pub(super) const RANKS: [Oid; 2] = [9090, 9091];
/// `to_bm25query` of words and an index's name.
const TO_QUERY: Oid = 9081;
/// `bm25_words` and `bm25_score`.
pub(crate) const WORDS: Oid = 9085;
pub(crate) const SCORE: Oid = 9086;

/// Where a column comes from.
enum From {
    Table(Arc<TableDef>, usize),
    Column(ColId),
}

/// The operators of a statement, as they are met.
struct Ranks<'a> {
    names: &'a mut Names,
    columns: BTreeMap<ColId, From>,
    next_col: ColId,
    /// What texts are ranked by so far: of which table and column, by which words, and what
    /// `bm25_score` takes for it.
    by: Vec<(u32, usize, Expr, [Expr; 2])>,
    /// Literals that are taken to be the same, so that others may not stand in their place.
    pinned: Vec<u32>,
}

/// Makes each `<@>` of `stmt` what stands for it. Adds the literals that must stay as they are to
/// `pinned`.
pub(super) fn rank(
    stmt: &mut Statement,
    (next_col, names): (&mut ColId, &mut Names),
    pinned: &mut Vec<u32>,
) -> SqlResult<()> {
    let mut ranks = Ranks {
        names,
        columns: BTreeMap::new(),
        next_col: *next_col,
        by: Vec::new(),
        pinned: Vec::new(),
    };
    ranks.gather_of(stmt);
    for_each_expr(stmt, &mut |e| ranks.gather_in(e));
    let mut wrong = None;
    for_each_expr(stmt, &mut |e| {
        if wrong.is_none() {
            wrong = ranks.rewrite(e).err();
        }
    });
    *next_col = ranks.next_col;
    pinned.append(&mut ranks.pinned);
    wrong.map_or(Ok(()), Err)
}

impl Ranks<'_> {
    fn gather_of(&mut self, stmt: &Statement) {
        match stmt {
            Statement::Select { rel, .. } => self.gather(rel),
            // `RETURNING` ranks what was written.
            Statement::Insert {
                table,
                source,
                row,
                conflict,
                ..
            } => {
                // A source that is a query gives its columns under the ids of the row's own.
                self.gather(source);
                self.columns_of(table, row.iter().copied());
                // The source of the update reads rows of its own, and none of a table.
                if let Some(met) = conflict.as_ref().and_then(|c| c.update.as_ref()) {
                    self.gather_of(&met.update);
                    self.columns_of(table, met.excluded.iter().copied());
                }
            }
            Statement::Update {
                table,
                source,
                row,
                cols,
                ..
            } => {
                self.columns_of(table, row.iter().copied());
                self.gather(source);
                self.columns_of(table, cols.iter().copied());
            }
            Statement::Delete { source, .. } => self.gather(source),
        }
    }

    fn columns_of(&mut self, table: &Arc<TableDef>, ids: impl Iterator<Item = ColId>) {
        let all = ids.enumerate();
        self.columns
            .extend(all.map(|(i, id)| (id, From::Table(Arc::clone(table), i))));
    }

    /// Notes where the columns of `rel` and of all in it come from.
    fn gather(&mut self, rel: &Rel) {
        let mut same_as = |id: ColId, e: &Expr| {
            if let Some(from) = column(e) {
                self.columns.insert(id, From::Column(from));
            }
        };
        match rel {
            Rel::Project { exprs, .. } => exprs.iter().for_each(|(id, e)| same_as(*id, e)),
            Rel::Aggregate { groups, .. } => groups.iter().for_each(|(id, e)| same_as(*id, e)),
            Rel::Common(c) => {
                let all = c.cols.iter().zip(&c.from);
                let all = all.map(|((id, _), from)| (*id, From::Column(*from)));
                self.columns.extend(all);
            }
            Rel::Scan { table, cols } => self.columns_of(table, cols.iter().copied()),
            Rel::Write(write, _) => {
                let returned = write.returning().iter();
                returned.for_each(|(to, e)| same_as(to.id, e));
                self.gather_of(write);
                return rel.each_expr(|e| self.gather_in(e));
            }
            _ => {}
        }
        rel.each_expr(|e| self.gather_in(e));
        rel.inputs().for_each(|r| self.gather(r));
    }

    fn gather_in(&mut self, e: &Expr) {
        e.visit(&mut |e| {
            if let Expr::Subquery { rel, .. } = e {
                self.gather(rel);
            }
        });
    }

    /// The table and the column that `text` is of.
    fn table_of(&self, text: &Expr) -> Option<(Arc<TableDef>, usize)> {
        let mut id = column(text)?;
        loop {
            match self.columns.get(&id)? {
                From::Table(table, at) => return Some((Arc::clone(table), *at)),
                // One that a recursion makes of itself is never met: its step has columns of its own.
                From::Column(from) if *from != id => id = *from,
                From::Column(_) => return None,
            }
        }
    }

    fn rewrite(&mut self, e: &mut Expr) -> SqlResult<()> {
        for c in e.children_mut() {
            self.rewrite(c)?;
        }
        if let Expr::Subquery { rel, .. } = e {
            let mut wrong = None;
            for_each_rel_expr(rel, &mut |e| {
                if wrong.is_none() {
                    wrong = self.rewrite(e).err();
                }
            });
            return wrong.map_or(Ok(()), Err);
        }
        let Expr::Op { oid, args, .. } = e else {
            return Ok(());
        };
        if !RANKS.contains(oid) {
            return Ok(());
        }
        let Ok([text, words]) = <[Expr; 2]>::try_from(std::mem::take(args)) else {
            return Err(SqlError::internal("<@> takes two operands"));
        };
        let Some((table, at)) = self.table_of(&text) else {
            let e = "left operand of <@> must reference a table column";
            let hint = "Use column_name <@> 'query text', not a constant.";
            return Err(SqlError::new(SqlState::WRONG_OBJECT_TYPE, e).with_hint(hint));
        };
        let [by, index] = self.by(&table, at, words)?;
        *e = Expr::Func {
            oid: SCORE,
            args: vec![text, by, index],
            ty: SqlType::new(FLOAT8),
            form: Form::Plain,
        };
        Ok(())
    }

    /// The subquery that gives what the texts of a column are ranked by for these words, and the number of
    /// the index that has them, or zero.
    fn by(&mut self, table: &Arc<TableDef>, at: usize, words: Expr) -> SqlResult<[Expr; 2]> {
        let known = self
            .by
            .iter()
            .find(|(t, c, asked, _)| (*t, *c) == (table.id, at) && same(asked, &words));
        if let Some((_, _, asked, by)) = known {
            if *asked != words {
                slots_of(asked, &mut self.pinned);
                slots_of(&words, &mut self.pinned);
            }
            return Ok(by.clone());
        }
        let mut read = Vec::new();
        words.columns(&mut read);
        let asked = words.clone();
        let is_query = words.ty().oid == BM25QUERY;
        let (words, named) = match is_query {
            true => named(words),
            false => (words, None),
        };
        let index = match &named {
            Some(name) => Some(index_named(table, at, name)?),
            // The first says how texts are ranked. Of those that do so alike the one that has most beside.
            None => ranked(table, at).min_by_key(|i| i.id).and_then(|first| {
                let by = |i: &SearchIndex| (i.holds.config(), i.options.weighing());
                let alike = ranked(table, at).filter(|i| by(i) == by(first));
                alike.max_by_key(|i| (i.included().len(), Reverse(i.id)))
            }),
        };
        let query = match is_query {
            true => Expr::Func {
                oid: WORDS,
                args: vec![words, constant(named.unwrap_or_default())],
                ty: SqlType::new(TEXT),
                form: Form::Plain,
            },
            false => words,
        };
        let cols: Vec<ColId> = (self.next_col..).take(table.columns.len()).collect();
        self.next_col += cols.len() as ColId + 1;
        let columns = table.columns.iter();
        columns.for_each(|c| self.names.push(&table.name, &c.name));
        self.names.push("", "");
        let by = Expr::Subquery {
            kind: SubqueryKind::Scalar,
            rel: Box::new(Rel::Ranking {
                column: cols[at],
                out: self.next_col - 1,
                input: Box::new(Rel::Scan {
                    table: Arc::clone(table),
                    cols,
                }),
                by: RankRef {
                    index: index.map(|i| NearRef {
                        id: i.id.into(),
                        name: i.name.clone(),
                        column: at,
                        included: i.included().to_vec(),
                        measure: Measure::Bm25,
                    }),
                    config: index.and_then(|i| i.holds.config()),
                    weighing: index.map(|i| i.options.weighing()).unwrap_or_default(),
                },
                query,
            }),
            ty: SqlType::new(BYTEA),
            // Words of a row around it: as any subquery that reads one.
            correlated: !read.is_empty(),
        };
        let index = Expr::Const {
            value: Value::Int(index.map_or(0, |i| i.id.into())),
            ty: SqlType::new(INT8),
            slot: None,
        };
        let by = [by, index];
        self.by.push((table.id, at, asked, by.clone()));
        Ok(by)
    }
}

fn constant(text: String) -> Expr {
    Expr::Const {
        value: Value::Str(text),
        ty: SqlType::new(TEXT),
        slot: None,
    }
}

/// The bm25 indexes over a column.
fn ranked(table: &TableDef, at: usize) -> impl Iterator<Item = &SearchIndex> {
    let over = move |i: &&SearchIndex| matches!(i.holds, Holds::Ranked(_)) && i.key() == Some(at);
    table.searches.iter().filter(over)
}

fn index_named<'t>(table: &'t TableDef, at: usize, name: &str) -> SqlResult<&'t SearchIndex> {
    let is = |i: &&SearchIndex| match qualified(name).as_deref() {
        Some([index]) => i.name == *index,
        Some([schema, index]) => *schema == *table.schema && i.name == *index,
        _ => false,
    };
    ranked(table, at).find(is).ok_or_else(|| {
        let e = format!(
            "there is no bm25 index \"{name}\" over column \"{}\" of table \"{}\"",
            table.columns[at].name, table.name
        );
        SqlError::new(SqlState::UNDEFINED_OBJECT, e)
    })
}

/// `query` and the index that it names in a constant, which then is the plan's own: another one is
/// another plan.
fn named(mut query: Expr) -> (Expr, Option<String>) {
    let mut name = None;
    match &mut query {
        Expr::Func { oid, args, .. } if *oid == TO_QUERY => {
            if let Some(Expr::Const { value, slot, .. }) = args.last_mut().map(uncast)
                && let Value::Str(index) = value
            {
                name = Some(index.clone());
                *slot = None;
            }
        }
        Expr::Cast { .. } | Expr::Const { .. } => {
            if let Expr::Const { value, slot, .. } = uncast(&mut query)
                && let Value::Str(text) = value
            {
                name = parts(text).0.map(str::to_string);
                // One that names no index has another plan than one that does.
                *slot = None;
            }
        }
        _ => {}
    }
    (query, name)
}

/// The literal under a cast that reads it.
fn uncast(e: &mut Expr) -> &mut Expr {
    if !matches!(&*e, Expr::Cast { arg, kind: CastKind::Io, .. } if arg.ty().oid == UNKNOWN) {
        return e;
    }
    match e {
        Expr::Cast { arg, .. } => arg,
        _ => unreachable!("it is a cast"),
    }
}
