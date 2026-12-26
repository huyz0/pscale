//! What tools ask of every table and of every text: `tableoid` and `COLLATE`.

use std::sync::Arc;

use pg_query::protobuf::{CollateClause, Node};
use pscale_exec::func::PARTITION_OF;

use super::{Binder, Clause, Item, string};
use crate::catalog::{ColumnDef, TableDef};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr, Form, Value};
use crate::resolve::Ctx;
use crate::types::{self, INT8, SqlType, UNKNOWN, type_name};

/// The collations that order texts by their bytes, which is the one order there is.
const BY_BYTES: [&str; 5] = ["default", "C", "POSIX", "ucs_basic", "pg_c_utf8"];

/// Postgres's system columns, which every table has.
const SYSTEM_COLUMNS: [&str; 6] = ["ctid", "xmin", "xmax", "cmin", "cmax", "tableoid"];

fn system_columns() -> SqlError {
    SqlError::unsupported("system columns")
}

impl Binder<'_> {
    /// The table that an item is, which a view or a subquery is not.
    fn table_of(&self, item: &Item) -> Option<Arc<TableDef>> {
        let (schema, name) = (item.table_schema.as_ref()?, item.table.as_ref()?);
        self.catalog.table(schema, name)
    }

    /// Whether `name` is a system column that `item` has.
    pub(super) fn is_system_column(&self, item: &Item, name: &str) -> bool {
        // The catalog that a definition or the `USING` of a new type is bound with has no tables.
        let alone = matches!(self.clause, Clause::Check | Clause::Key | Clause::Transform);
        let table = || alone || self.table_of(item).is_some();
        SYSTEM_COLUMNS.contains(&name) && table()
    }

    /// The system column `name` of a table in `FROM`: `tableoid`, which `pg_dump` and `\d` select,
    /// is the table's number, or its partition's, where the table has a row, and no other is supported.
    pub(super) fn system_column(&mut self, item: &Item, name: &str, loc: i32) -> SqlResult<Expr> {
        if self.clause == Clause::Check {
            // `scanRTEForColumn`.
            return Err(match name {
                "tableoid" => system_columns(),
                _ => self.err_at(
                    SqlState::INVALID_COLUMN_REFERENCE,
                    format!("system column \"{name}\" reference in check constraint is invalid"),
                    loc,
                ),
            });
        }
        let table = { self.table_of(item) }
            .filter(|_| name == "tableoid")
            .ok_or_else(system_columns)?;
        if self.drawing.is_some()
            && let Some(first) = item.cols.first()
        {
            // It is a column where the query is written back.
            return Ok(Expr::Func {
                oid: 0,
                args: vec![Expr::Col {
                    id: first.id,
                    ty: first.ty,
                }],
                ty: SqlType::new(types::OID),
                form: Form::TableOid,
            });
        }
        // An outer join has no row where a column that is never null is: the hidden row id at last. The
        // columns were numbered one after another, those that are hidden too.
        let never_null = table.columns.iter().position(ColumnDef::never_null);
        let shown = table.columns.iter().position(|c| !c.is_hidden());
        let (at, (from, first)) = never_null
            .zip(shown.zip(item.cols.first()))
            .ok_or_else(system_columns)?;
        let (id, ty) = (first.id - from as ColId + at as ColId, table.columns[at].ty);
        let there = Expr::IsNull {
            arg: Box::new(Expr::Col { id, ty }),
            negated: true,
        };
        let ty = SqlType::new(types::OID);
        let constant = Expr::Const {
            value: Value::Int(table.id.into()),
            ty: SqlType::new(INT8),
            slot: None,
        };
        let number = self.coerce(constant, ty, Ctx::Explicit, -1)?;
        let mut number = number.ok_or_else(system_columns)?;
        if let Some(d) = &table.divided {
            // That of the partition which the row is in.
            let key = d.columns.iter().map(|&c| Expr::Col {
                id: first.id - from as ColId + c as ColId,
                ty: table.columns[c].ty,
            });
            number = Expr::Func {
                oid: PARTITION_OF,
                args: std::iter::once(number).chain(key).collect(),
                ty,
                form: Form::Plain,
            };
        }
        Ok(Expr::Case {
            operand: None,
            whens: vec![(there, number)],
            otherwise: None,
            ty,
            form: Form::Plain,
        })
    }

    /// `transformCollateClause`.
    pub(super) fn collate(&mut self, c: &CollateClause) -> SqlResult<Expr> {
        let arg = self.expr(c.arg.as_deref().unwrap_or(&Node::default()))?;
        let ty = arg.ty().oid;
        let of = types::element_type(ty).unwrap_or(ty);
        if types::category(of) != b'S' && ty != UNKNOWN {
            let e = format!("collations are not supported by type {}", type_name(ty));
            return Err(self.err_at(SqlState::DATATYPE_MISMATCH, e, c.location));
        }
        let names: Vec<&str> = c.collname.iter().filter_map(string).collect();
        let name = match names[..] {
            [name] | ["pg_catalog", name] => name,
            _ => "",
        };
        if let Some(name) = BY_BYTES.into_iter().find(|n| *n == name) {
            // Two in one operation are an error, and which are in one is not looked at.
            if self.collation.get_or_insert_with(|| name.to_string()) != name {
                self.refuse_later("two collations in one statement");
            }
            if self.drawing.is_some() {
                let arg = self.resolve_unknown_as_text(arg);
                let ty = arg.ty();
                return Ok(Expr::Func {
                    oid: 0,
                    args: vec![arg],
                    ty,
                    form: Form::Collated(name),
                });
            }
            return Ok(arg);
        }
        if name == "unicode" {
            return Err(SqlError::unsupported("the collation \"unicode\""));
        }
        if let [schema, _] = names[..]
            && !matches!(schema, "pg_catalog" | "information_schema" | "public")
            && !self.catalog.schema_exists(schema)
        {
            let e = format!("schema \"{schema}\" does not exist");
            return Err(self.err_at(SqlState::INVALID_SCHEMA_NAME, e, c.location));
        }
        let e = format!(
            "collation \"{}\" for encoding \"UTF8\" does not exist",
            names.join(".")
        );
        Err(self.err_at(SqlState::UNDEFINED_OBJECT, e, c.location))
    }
}
