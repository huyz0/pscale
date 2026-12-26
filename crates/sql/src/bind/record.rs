//! Whole rows as values: `ROW(..)`, a table's name in an expression, and the fields of either.
//!
//! What a record's fields are is known to the binder alone: a [`SqlType`] of `record` has, as its
//! modifier, the place of a [`RowType`] in [`Binder::rows`]. It is gone from the types of the
//! statement's result, where a table's row type has its own OID instead.

mod compare;
mod fields;
mod named;

use std::sync::Arc;

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{FuncCall, Node, RowExpr};

pub(super) use named::null_of;

use super::{Binder, Item, OutputColumn, ScopeCol, inner, string};
use crate::catalog::{TableDef, ViewDef};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ArrayForm, ColId, Expr, Value};
use crate::types::{self, BOOL, RECORD, RECORDARRAY, SqlType, UNKNOWN, type_name};

/// `MaxTupleAttributeNumber`.
const MOST: usize = pscale_exec::types::record::MAX_FIELDS;

/// The fields of a record, and the table or view whose rows are such.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RowType {
    fields: Vec<(Arc<str>, SqlType)>,
    /// Its OID and its name, as messages show it.
    named: Option<(u32, String)>,
}

/// What an item of `FROM` is of, for its name as a value.
#[derive(Clone, Debug, Default)]
pub(crate) struct Whole {
    pub of: Of,
    /// A column of it that is never null but where a join found no row, if no name reaches it.
    pub mark: Option<ColId>,
    /// Whether an outer join may give nulls in the place of its rows.
    pub nullable: bool,
    /// The columns that such a row has now, where a stored query knows of others.
    pub now: Option<Vec<ScopeCol>>,
}

/// The table or the view that an item is.
#[derive(Clone, Debug, Default)]
pub(crate) enum Of {
    #[default]
    Neither,
    /// That of a `CHECK` or of a `COPY`'s `WHERE`, whose rows are refused as values.
    Condition,
    /// The columns that a join merges, by the name behind its `USING`.
    Using,
    Table(Arc<TableDef>),
    View(Arc<ViewDef>),
}

/// Whether `ty` is a record, or an array of such.
fn is_record(ty: SqlType) -> bool {
    matches!(ty.oid, RECORD | RECORDARRAY)
}

/// Whether `e` is a `ROW(..)` that the text has, and not a whole row of a table.
pub(super) fn is_row(e: &Expr) -> bool {
    matches!(
        e,
        Expr::Array {
            form: ArrayForm::Row { whole: None, .. },
            ..
        }
    )
}

/// Whether `e` is made of fields where it stands (`RowExpr`): a `ROW(..)`, also as a table's row, and
/// what a join merges.
pub(super) fn has_fields(e: &Expr) -> bool {
    let of_none = |whole: &Option<Arc<str>>| whole.as_ref().is_none_or(|w| w.is_empty());
    matches!(e, Expr::Array { form: ArrayForm::Row { whole, .. }, .. } if of_none(whole))
}

pub(super) fn known(value: bool) -> Expr {
    Expr::Const {
        value: Value::Bool(value),
        ty: SqlType::new(BOOL),
        slot: None,
    }
}

impl RowType {
    /// The table or view whose rows are such.
    pub fn relation(&self) -> Option<u32> {
        self.named.as_ref().map(|n| n.0)
    }
}

impl Binder<'_> {
    /// The type of the records of these fields.
    fn row_type(&mut self, row: RowType) -> SqlType {
        let at = self.rows.iter().position(|r| **r == row);
        let at = at.unwrap_or_else(|| {
            self.rows.push(Arc::new(row));
            self.rows.len() - 1
        });
        SqlType::with_typmod(RECORD, at as i32)
    }

    fn fields_in(&self, ty: SqlType) -> Option<&Arc<RowType>> {
        let at = usize::try_from(ty.typmod).ok()?;
        self.rows.get(at).filter(|_| is_record(ty))
    }

    /// The name of a type in a message.
    pub(crate) fn shown(&self, ty: SqlType) -> String {
        match self.fields_in(ty).and_then(|r| r.named.as_ref()) {
            Some((_, name)) if ty.oid == RECORDARRAY => format!("{name}[]"),
            Some((_, name)) => name.clone(),
            None => type_name(ty.oid).to_string(),
        }
    }

    /// `e`, whose message names the types of `args` in turn, with the names of tables' rows.
    pub(super) fn naming(&self, mut e: SqlError, args: &[SqlType]) -> SqlError {
        let mut from = e.message.find(['(', ':']).unwrap_or(0);
        for ty in args.iter().filter(|t| is_record(**t)) {
            let own = type_name(ty.oid);
            let Some(at) = e.message[from..].find(own) else {
                break;
            };
            let (at, name) = (from + at, self.shown(*ty));
            e.message.replace_range(at..at + own.len(), &name);
            from = at + name.len();
        }
        e
    }

    /// The type `oid` of what a function makes of `args`: records of the same fields, where it
    /// is a record and one of them is.
    pub(super) fn of_same_rows(&self, oid: u32, args: &[Expr]) -> SqlType {
        let ty = SqlType::new(oid);
        let mut given = args.iter().map(Expr::ty).filter(|t| is_record(*t));
        match given.next() {
            Some(t) if is_record(ty) => SqlType { oid, ..t },
            _ => ty,
        }
    }

    /// What a row description says of the result column `c`.
    pub(super) fn describe(&self, c: &mut OutputColumn) {
        if !is_record(c.ty) {
            return;
        }
        let named = self.fields_in(c.ty).and_then(|r| r.named.as_ref());
        let oid = named.filter(|_| c.ty.oid == RECORD).map(|n| n.0);
        c.ty = SqlType::new(oid.unwrap_or(c.ty.oid));
    }

    /// Whether a view can have the result column `c` (`CheckAttributeType`).
    pub(super) fn may_be_stored(&self, c: &OutputColumn) -> SqlResult<()> {
        if !is_record(c.ty) {
            return Ok(());
        }
        if self.fields_in(c.ty).is_some_and(|r| r.named.is_some()) {
            return Err(SqlError::unsupported("a view's column of a table's rows"));
        }
        let e = format!(
            "column \"{}\" has pseudo-type {}",
            c.name,
            type_name(c.ty.oid)
        );
        Err(SqlError::new(SqlState::INVALID_TABLE_DEFINITION, e))
    }

    /// The OID of the row type of the table or view whose rows `ty` is of.
    pub(super) fn row_oid(&self, ty: SqlType) -> Option<u32> {
        let named = self
            .fields_in(ty)
            .filter(|_| ty.oid == RECORD)?
            .named
            .as_ref();
        named.map(|n| n.0)
    }

    /// [`Self::func_call`], but that a function that does not exist, of one record, is the field
    /// of that name (`ParseFuncOrColumn`).
    pub(super) fn func_or_field(&mut self, f: &FuncCall) -> SqlResult<Expr> {
        let e = match self.func_call(f) {
            Err(e) if e.code == SqlState::UNDEFINED_FUNCTION => e,
            other => return other,
        };
        // It may be of a call in its arguments, which has seen to its own.
        let mut args = match self.unmatched.take() {
            Some((at, args)) if at == f.location => args,
            _ => return Err(e),
        };
        let types: Vec<SqlType> = args.iter().map(Expr::ty).collect();
        // `could_be_projection`.
        let plain = !f.agg_distinct
            && !f.agg_star
            && !f.agg_within_group
            && !f.func_variadic
            && f.agg_order.is_empty()
            && f.agg_filter.is_none()
            && f.over.is_none()
            && !matches!(f.args.first().and_then(inner), Some(N::NamedArgExpr(_)));
        if plain
            && let ([name], [arg]) = (&f.funcname[..], &args[..])
            && let Some(name) = string(name)
            && let Some(row) = self.fields_of(arg)
            && row.fields.iter().any(|f| *f.0 == *name)
        {
            return self.field(args.remove(0), name, f.location);
        }
        Err(self.naming(e, &types))
    }

    /// The column that `base` with the first of `fields` behind it is, where `base` alone names
    /// an item of `FROM`: `(t).a`.
    pub(super) fn column_of(&mut self, base: &Node, fields: &[Node]) -> SqlResult<Option<Expr>> {
        let (Some(N::ColumnRef(c)), Some(field)) = (inner(base), fields.first().and_then(string))
        else {
            return Ok(None);
        };
        let star = ends_in_star(&c.fields);
        let names: Vec<&str> = c.fields.iter().filter_map(string).collect();
        let [name] = names[..] else {
            return Ok(None);
        };
        // A column of that name comes first.
        let column = |i: &Item| i.cols_visible && i.cols.iter().any(|c| *c.name == *name);
        if !star && self.scopes.iter().any(|s| s.items.iter().any(column)) {
            return Ok(None);
        }
        match self.named(name, c.location)? {
            Some(item) if !item.scalar => self.lookup(Some(name), field, c.location).map(Some),
            _ => Ok(None),
        }
    }

    /// Whether `ty` is that of arrays of the rows of a table, which has no number here.
    pub(super) fn is_array_of_named(&self, ty: SqlType) -> bool {
        ty.oid == RECORDARRAY && self.fields_in(ty).is_some_and(|r| r.named.is_some())
    }

    /// `transformRowExpr`, a `*` in it being all that it stands for.
    pub(super) fn row_expr(&mut self, r: &RowExpr) -> SqlResult<Expr> {
        let mut args = Vec::with_capacity(r.args.len());
        for a in &r.args {
            match self.star(Some(a), 0)? {
                Some(all) => args.extend(all.into_iter().map(|t| t.expr)),
                None => {
                    let e = self.expr(a)?;
                    self.leave_untyped(&e);
                    args.push(e);
                }
            }
        }
        if args.len() > MOST {
            let message = format!("ROW expressions can have at most {MOST} entries");
            return Err(self.err_at(SqlState::TOO_MANY_COLUMNS, message, r.location));
        }
        let names = (1..=args.len()).map(|i| Arc::from(format!("f{i}")));
        Ok(self.row(names.collect(), args))
    }

    fn row(&mut self, names: Vec<Arc<str>>, args: Vec<Expr>) -> Expr {
        let types = args.iter().map(Expr::ty);
        let ty = self.row_type(RowType {
            fields: names.iter().cloned().zip(types).collect(),
            named: None,
        });
        Expr::Array {
            form: ArrayForm::Row {
                names: names.into(),
                whole: None,
                guarded: false,
            },
            args,
            ty,
        }
    }

    /// A call that gives rows of these columns, each a call of its own that reads one.
    pub(super) fn row_of_sets(&mut self, columns: Vec<(&str, Expr)>) -> Expr {
        let (names, args): (Vec<_>, _) = columns.into_iter().map(|(n, e)| (n.into(), e)).unzip();
        self.row(names, args)
    }

    /// `makeWholeRowVar`: the row that `item` stands for, which is null where an outer join found
    /// none.
    pub(super) fn whole_row(&mut self, item: &Item) -> SqlResult<Expr> {
        if let ([col], true) = (&item.cols[..], item.scalar) {
            return Ok(Expr::Col {
                id: col.id,
                ty: col.ty,
            });
        }
        if matches!(item.whole.of, Of::Condition) {
            return Err(SqlError::unsupported("whole-row references in a condition"));
        }
        // Dropped columns keep their places among those of a join, without a name.
        let left = |c: &&ScopeCol| !c.name.is_empty();
        let cols = item.whole.now.as_ref().unwrap_or(&item.cols);
        let cols: Vec<&ScopeCol> = cols.iter().filter(left).collect();
        // The table's columns that are among them, in their order.
        let shown = match &item.whole.of {
            Of::Table(t) if item.whole.now.is_none() => &t.columns[..],
            _ => &[],
        };
        let shown = shown.iter().filter(|c| !c.is_hidden());
        let mut mark = None;
        // What a join merges is a `ROW(..)` of its own, which is there without a row.
        if item.whole.nullable && !matches!(item.whole.of, Of::Using) {
            let own = shown.clone().position(|c| c.never_null());
            mark = own.map(|i| cols[i].id).or(item.whole.mark);
            if mark.is_none() {
                // The statement is bound once more, with a column to tell by.
                self.needs_marks = true;
                return Err(SqlError::unsupported("whole-row references"));
            }
        }
        let mut names: Vec<Arc<str>> = cols.iter().map(|c| c.name.clone()).collect();
        // Its type has the table's own names, whatever the alias calls them.
        for (name, c) in names.iter_mut().zip(shown) {
            *name = c.name.clone();
        }
        let types = cols.iter().map(|c| c.ty);
        let fields = names.iter().cloned().zip(types).collect();
        let ty = self.of_named(&item.whole.of, fields);
        let cols = cols.iter().map(|c| Expr::Col { id: c.id, ty: c.ty });
        let guard = mark.map(|id| Expr::Col {
            id,
            ty: SqlType::new(BOOL),
        });
        Ok(Expr::Array {
            form: ArrayForm::Row {
                names: names.into(),
                whole: Some(match item.whole.of {
                    Of::Using => "".into(),
                    _ => item.name.as_deref().unwrap_or_default().into(),
                }),
                guarded: guard.is_some(),
            },
            args: guard.into_iter().chain(cols).collect(),
            ty,
        })
    }

    /// The item whose name alone, or with a `*`, stands for its rows.
    pub(super) fn whole_named(&mut self, name: &str, loc: i32) -> SqlResult<Option<Expr>> {
        match self.named(name, loc)? {
            Some(item) => self.whole_row(&item).map(Some),
            None => Ok(None),
        }
    }
}

/// Field `at` of `e`; of what is made field by field, that alone.
pub(crate) fn pick(e: Expr, at: usize, name: &Arc<str>, ty: SqlType) -> Expr {
    match e {
        Expr::Array {
            form: ArrayForm::Row { guarded, .. },
            mut args,
            ..
        } => args.swap_remove(at + usize::from(guarded)),
        e => Expr::Array {
            form: ArrayForm::Field(at, name.clone()),
            args: vec![e],
            ty: match ty.oid {
                UNKNOWN => SqlType::new(types::TEXT),
                _ => ty,
            },
        },
    }
}

/// Whether `n` is a `*` behind something.
pub(super) fn ends_in_star(n: &[Node]) -> bool {
    matches!(n.last().and_then(inner), Some(N::AStar(_)))
}
