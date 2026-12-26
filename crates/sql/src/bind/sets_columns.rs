//! Column definition lists: the columns that `FROM f(..) AS x(a int, ..)` gives a function that
//! returns `record` (`transformRangeFunction`, `addRangeTableEntryForFunction`).

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{Node, RangeFunction};
use pscale_exec::sets::SetFunc;
use std::sync::Arc;

use super::{Binder, inner, location};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ArrayForm, Expr, SetCall, Value};
use crate::types::{self, SqlType, TEXT, UNKNOWN};

/// `MaxHeapAttributeNumber`.
const MAX_COLUMNS: usize = 1600;
/// `MaxTupleAttributeNumber`.
const MAX_TOGETHER: usize = 1664;

/// Where a list starts.
fn start(list: &[Node]) -> i32 {
    list.first().map_or(-1, |d| match inner(d) {
        Some(N::ColumnDef(d)) => d.location,
        _ => location(d),
    })
}

impl Binder<'_> {
    /// Refuses a list behind the whole item if a function in it has its own.
    pub(super) fn two_lists(&self, f: &RangeFunction) -> SqlError {
        self.err_at(
            SqlState::SYNTAX_ERROR,
            "multiple column definition lists are not allowed for the same function",
            start(&f.coldeflist),
        )
    }

    /// Refuses the list behind a whole item of `FROM`, unless it is of one call alone; there are
    /// `calls` of them.
    pub(super) fn one_list(&self, f: &RangeFunction, calls: usize) -> SqlResult<()> {
        let (message, hint) = if calls != 1 && f.is_rowsfrom {
            (
                "ROWS FROM() with multiple functions cannot have a column definition list",
                "Put a separate column definition list for each function inside ROWS FROM().",
            )
        } else if calls != 1 {
            (
                "UNNEST() with multiple arguments cannot have a column definition list",
                "Use separate UNNEST() calls inside ROWS FROM(), and attach a column definition \
                 list to each one.",
            )
        } else if f.ordinality {
            (
                "WITH ORDINALITY cannot be used with a column definition list",
                "Put the column definition list inside ROWS FROM().",
            )
        } else {
            return Ok(());
        };
        let e = self.err_at(SqlState::SYNTAX_ERROR, message, start(&f.coldeflist));
        Err(e.with_hint(hint))
    }

    /// Refuses more columns than a row can have; the first function is at `at`.
    pub(super) fn few_columns(&self, columns: usize, at: i32) -> SqlResult<()> {
        if columns <= MAX_TOGETHER {
            return Ok(());
        }
        let message = format!("functions in FROM can return at most {MAX_TOGETHER} columns");
        Err(self.err_at(SqlState::TOO_MANY_COLUMNS, message, at))
    }

    /// Gives `call`, whose own columns are `cols`, those that `list` defines, if it returns
    /// `record`; refuses the list if it does not, and that there is none if it does.
    pub(super) fn define_columns(
        &mut self,
        call: &mut SetCall,
        cols: &mut Vec<(Arc<str>, SqlType)>,
        list: &[Node],
        at: i32,
    ) -> SqlResult<()> {
        let is_record = matches!(call.func, SetFunc::Records(_));
        let wrong = match (list, is_record) {
            ([], false) => return Ok(()),
            ([], true) => "a column definition list is required for functions returning \"record\"",
            (_, false) if call.func.columns().len() > 1 => {
                "a column definition list is redundant for a function with OUT parameters"
            }
            (_, false) => {
                "a column definition list is only allowed for functions returning \"record\""
            }
            (_, true) => "",
        };
        if !wrong.is_empty() {
            let at = if is_record { at } else { start(list) };
            return Err(self.err_at(SqlState::SYNTAX_ERROR, wrong, at));
        }
        if list.len() > MAX_COLUMNS {
            let message = format!("column definition lists can have at most {MAX_COLUMNS} entries");
            return Err(self.err_at(SqlState::TOO_MANY_COLUMNS, message, start(list)));
        }
        cols.clear();
        for d in list {
            let Some(N::ColumnDef(d)) = inner(d) else {
                continue;
            };
            if d.type_name.as_ref().is_some_and(|t| t.setof) {
                return Err(self.err_at(
                    SqlState::INVALID_TABLE_DEFINITION,
                    format!("column \"{}\" cannot be declared SETOF", d.colname),
                    d.location,
                ));
            }
            if d.coll_clause.is_some() {
                return Err(SqlError::unsupported("COLLATE"));
            }
            let ty = self.type_name(d.type_name.as_ref())?;
            cols.push((d.colname.as_str().into(), ty));
        }
        // CheckAttributeNamesTypes.
        for (i, (name, _)) in cols.iter().enumerate() {
            if cols[..i].iter().any(|(n, _)| n == name) {
                let message = format!("column name \"{name}\" specified more than once");
                return Err(SqlError::new(SqlState::DUPLICATE_COLUMN, message));
            }
        }
        if let Some((name, ty)) =
            (cols.iter()).find(|(_, t)| matches!(t.oid, types::VOID | types::RECORD))
        {
            if ty.oid == types::RECORD {
                return Err(SqlError::unsupported(
                    "a column of rows in a column definition list",
                ));
            }
            let of = types::type_name(ty.oid);
            let message = format!("column \"{name}\" has pseudo-type {of}");
            return Err(SqlError::new(SqlState::INVALID_TABLE_DEFINITION, message));
        }
        let names = cols.iter().map(|(name, _)| {
            self.resolve_unknown_as_text(Expr::Const {
                value: Value::Str(name.to_string()),
                ty: SqlType::new(UNKNOWN),
                slot: None,
            })
        });
        call.args.push(Expr::Array {
            form: ArrayForm::Build { nested: false },
            args: names.collect(),
            ty: SqlType::new(types::array_type(TEXT).unwrap_or(TEXT)),
        });
        Ok(())
    }
}
