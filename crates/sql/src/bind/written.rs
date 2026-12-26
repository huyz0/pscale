//! The table or the view that a statement writes to.

use std::sync::Arc;

use pg_query::protobuf::RangeVar;

use super::relation::Relation;
use super::route::{Does, Route, permission};
use super::{Binder, Item, ScopeCol};
use crate::catalog::TableDef;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::ColId;

/// What a statement writes to, as it names it.
pub(super) struct Written {
    /// The table, or the view as one.
    pub(super) shown: Arc<TableDef>,
    /// Its columns.
    pub(super) ids: Vec<ColId>,
    pub(super) alias: String,
    pub(super) unaliased: bool,
    /// How a view's rows get to a table.
    pub(super) route: Option<Route>,
}

impl Written {
    /// It where names are looked up, its columns being `ids`.
    pub(super) fn item(&self, ids: &[ColId]) -> Item {
        Binder::written_item(&self.shown, ids, &self.alias, self.unaliased)
    }

    /// The table that the rows are in, and its columns.
    pub(super) fn table(&self) -> (&Arc<TableDef>, &[ColId]) {
        match &self.route {
            Some(route) => (&route.table, &route.ids),
            None => (&self.shown, &self.ids),
        }
    }
}

/// What `transformMergeStmt` says of a target that is one of `these`.
fn no_merge(name: &str, these: &str) -> SqlError {
    let e = format!("cannot execute MERGE on relation \"{name}\"");
    let detail = format!("This operation is not supported for {these}.");
    SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e).with_detail(detail)
}

impl Binder<'_> {
    /// What a statement that `does` something writes to.
    pub(super) fn target(&mut self, r: Option<&RangeVar>, does: Does) -> SqlResult<Written> {
        let r = r.ok_or_else(|| SqlError::new(SqlState::SYNTAX_ERROR, "missing target table"))?;
        if !r.inh {
            return Err(SqlError::unsupported("ONLY"));
        }
        let relation = self.relation(&r.schemaname, &r.relname, r.location);
        let merges = matches!(does, Does::Merge(..));
        let relation =
            relation.map_err(|e| match merges && e.code == SqlState::WRONG_OBJECT_TYPE {
                true => no_merge(&r.relname, "sequences"),
                false => e,
            })?;
        let (shown, route) = match relation {
            Relation::Table(t) => {
                permission(&t)?;
                if merges && t.is_materialized() {
                    return Err(no_merge(&t.name, "materialized views"));
                }
                self.not_materialized(&t);
                (t, None)
            }
            Relation::View(v) => {
                let shown = self.view_as_table(&v)?;
                let route = self.route(&v, &shown, does)?;
                (shown, Some(route))
            }
        };
        let alias = r
            .alias
            .as_ref()
            .map_or(r.relname.clone(), |a| a.aliasname.clone());
        let ids = self.row_of(&shown, &alias);
        Ok(Written {
            shown,
            ids,
            alias,
            unaliased: r.alias.is_none(),
            route,
        })
    }

    /// `CheckValidResultRel`: the rows of a materialized view are its query's. Told once nothing else is wrong.
    fn not_materialized(&mut self, table: &TableDef) {
        if table.is_materialized() {
            let e = format!("cannot change materialized view \"{}\"", table.name);
            let e = SqlError::new(SqlState::WRONG_OBJECT_TYPE, e);
            self.pending.get_or_insert(e);
        }
    }

    /// New columns for a row of `table`, which goes by `alias`.
    pub(super) fn row_of(&mut self, table: &TableDef, alias: &str) -> Vec<ColId> {
        let columns = table.columns.iter();
        columns.map(|c| self.new_col(alias, &c.name)).collect()
    }

    pub(crate) fn table_item(
        table: &TableDef,
        ids: &[ColId],
        alias: &str,
        unaliased: bool,
    ) -> Item {
        Item {
            name: Some(alias.to_string()),
            table: Some(table.name.clone()),
            schema: unaliased.then(|| table.schema.clone()),
            table_schema: Some(table.schema.clone()),
            cols: table
                .columns
                .iter()
                .zip(ids)
                .filter(|(c, _)| !c.is_hidden())
                .map(|(c, id)| ScopeCol {
                    name: c.name.clone(),
                    id: *id,
                    ty: c.ty,
                })
                .collect(),
            rel_visible: true,
            scalar: false,
            cols_visible: true,
            join: false,
            whole: super::Whole {
                of: super::Of::Condition,
                ..super::Whole::default()
            },
        }
    }

    /// [`Self::table_item`] of a table that a statement writes, whose rows can be values too.
    pub(crate) fn written_item(
        table: &Arc<TableDef>,
        ids: &[ColId],
        alias: &str,
        unaliased: bool,
    ) -> Item {
        let mut item = Self::table_item(table, ids, alias, unaliased);
        item.whole.of = super::Of::Table(Arc::clone(table));
        item
    }
}
