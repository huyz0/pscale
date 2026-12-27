//! `ALTER COLUMN ... TYPE` (`ATExecAlterColumnType`).

use std::iter::repeat;
use std::sync::Arc;

use pscale_sql::utility::{
    Retyped, WrittenType, check_reads, key_class, key_type, retyped_check, retyped_default,
};
use pscale_sql::{CheckDef, IndexDef, Needed, SqlError, SqlState, TableDef};

use super::rewrite::Cast;
use super::{Change, column};
use crate::Error;
use crate::define::error;
use crate::depend::Target;
use crate::table::Table;
use crate::view::part_of;

/// The columns that an `ALTER TABLE` gives another type.
#[derive(Default)]
pub(super) struct Types {
    /// What each is to be, read before anything is done.
    wanted: Vec<Retyped>,
    /// The table before the first was changed.
    before: Option<Arc<TableDef>>,
    /// Those that were.
    changed: Vec<Retyped>,
}

impl Change<'_> {
    /// `ATPrepCmd`: what the columns are to be is read over the table as the statement finds it.
    pub(super) async fn read_types(&mut self) -> Result<(), Error> {
        let of = self.of;
        let Some(def) = self.found.as_ref().map(|t| Arc::clone(&t.def)) else {
            return Ok(());
        };
        for (name, to) in of.retyped_columns() {
            of.check_transform(to, &def)?;
            let at = column(&def, name)?;
            let schema = of.retyped_schema(to);
            self.db.have_schemas(self.txn, schema).await?;
            if def.columns[at].identity.is_some() {
                self.retype_identity(&def, at, to).await?;
            }
            let under = (self.by.style, self.by.now);
            let retyped = of.retyped(to, (&def, at), under)?;
            self.types.wanted.push(retyped);
        }
        Ok(())
    }

    async fn retype_identity(
        &mut self,
        def: &TableDef,
        at: usize,
        to: &WrittenType,
    ) -> Result<(), Error> {
        let options = self.of.type_option(to);
        let Some(mut s) = self.identity_of(def, at).await? else {
            return Ok(());
        };
        let (path, own) = (self.by.path, self.by.own);
        self.db
            .change_sequence(self.txn, &mut s, &options, path, own)
            .await
    }

    pub(super) async fn retype(&mut self, table: &Table, name: &str) -> Result<(), Error> {
        let def = &table.def;
        let at = column(def, name)?;
        let before = self.types.before.get_or_insert_with(|| Arc::clone(def));
        if before.columns[at].ty != def.columns[at].ty {
            let e = format!("cannot alter type of column \"{name}\" twice");
            return Err(error(SqlState::FEATURE_NOT_SUPPORTED, e));
        }
        self.is_unread(table, at).await?;
        // They come in the order in which they were read.
        let to = self.types.wanted.remove(0);
        let default = retyped_default(&def.columns[at], to.ty)?;
        let mut new = (**def).clone();
        (new.columns[at].ty, new.columns[at].default) = (to.ty, default);
        self.uses(def, &new).await?;
        self.db
            .put_column(self.txn, self.id, at, &new.columns[at])?;
        self.types.changed.push(to);
        Ok(())
    }

    /// `RememberAllDependentForRebuilding`: no view reads column `at` of `table`.
    async fn is_unread(&self, table: &Table, at: usize) -> Result<(), Error> {
        let of = [Target {
            id: self.id,
            part: Some(part_of(Needed::Column(at))?),
            name: String::new(),
        }];
        let uses = { self.db }
            .uses_of_parts(self.txn, &of, &[], self.by.path)
            .await?;
        let Some(view) = uses.iter().find(|d| d.is_view()) else {
            return Ok(());
        };
        let e = "cannot alter type of a column used by a view or rule";
        let (view, column) = (view.what(), &table.def.columns[at].name);
        Err(SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e)
            .with_detail(format!(
                "rule _RETURN on {view} depends on column \"{column}\""
            ))
            .into())
    }

    /// `ATPostAlterTypeCleanup`: what was defined over the old types is over the new ones now.
    pub(super) async fn after_types(&mut self) -> Result<(), Error> {
        let Some(old) = self.types.before.take() else {
            return Ok(());
        };
        let changed = std::mem::take(&mut self.types.changed);
        let is_changed = |c: &usize| changed.iter().any(|r| r.column == *c);
        let is_written =
            |c: &usize| { changed.iter() }.any(|r| r.column == *c && r.values.is_some());
        let mut table = self.db.table(self.txn, self.id).await?;
        let key = &table.rows.primary_key;
        for c in key.iter().filter(|c| is_changed(c)) {
            key_type(table.def.columns[*c].ty.oid)?;
        }
        // In the order of the changes.
        let pairs = { changed.iter() }.flat_map(|r| table.indexes.iter().map(move |i| (r, i)));
        for (_, i) in pairs.filter(|(r, i)| i.columns.contains(&r.column)) {
            for (c, class) in i.columns.iter().zip(i.classes.iter().chain(repeat(&None))) {
                let class = class.map(String::from);
                key_class(class.as_slice(), table.def.columns[*c].ty.oid)?;
            }
        }
        for i in &table.searches {
            if is_changed(&i.columns[0]) {
                let ty = |def: &TableDef| def.columns[i.columns[0]].ty;
                i.takes(ty(&old), ty(&table.def))?;
            }
        }
        self.checks_again(&old, &table.def, &changed).await?;
        self.foreign_again(&changed).await?;
        if changed.iter().all(|r| r.values.is_none()) {
            return Ok(());
        }
        let rekeyed = key.iter().any(is_written);
        self.rewrite(&table, rekeyed).await?;
        table = self.db.table(self.txn, self.id).await?;
        // In the order of `ATPostAlterTypeCleanup`, by which a row is told of the first index it breaks:
        // those that stay, those of constraints, the others.
        let order = |i: &&IndexDef| {
            let first = changed.iter().position(|r| i.columns.contains(&r.column));
            let constraint = table.unique_constraints.contains(&i.name);
            (first.is_some(), !constraint && first.is_some(), first, i.id)
        };
        let mut indexes: Vec<_> = table.indexes.iter().collect();
        indexes.sort_by_key(order);
        for i in indexes {
            if rekeyed || i.columns.iter().any(is_written) {
                self.rebuild(&table, i).await?;
            }
        }
        if self.divided {
            // Its partitions have the rows.
            return Ok(());
        }
        let rewritten = self.out.rewritten.as_mut();
        let rewritten = rewritten.ok_or_else(|| SqlError::internal("rows are not rewritten"))?;
        let casts = changed.into_iter().filter_map(|r| {
            let (column, ty) = (r.column, r.ty);
            r.values.map(|values| Cast { column, ty, values })
        });
        rewritten.casts.extend(casts);
        Ok(())
    }

    /// Makes the `CHECK`s that read one of the `changed` columns of `old` anew for `def`, in Postgres's
    /// order, which is that in which their numbers go: by the columns, and those of one by age.
    async fn checks_again(
        &mut self,
        old: &TableDef,
        def: &TableDef,
        changed: &[Retyped],
    ) -> Result<(), Error> {
        let mut left = Vec::with_capacity(def.checks.len());
        for c in &old.checks {
            left.push((c, check_reads(c, old)?));
        }
        left.sort_by_key(|(c, _)| c.id);
        let mut new = def.clone();
        for r in changed {
            for (c, _) in left.extract_if(.., |(_, reads)| reads.contains(&r.column)) {
                let again = CheckDef {
                    id: self.db.take_id(self.txn)?,
                    expr: retyped_check(c, old, def)?,
                    ..c.clone()
                };
                self.txn.write(&self.check_key(c)?, None)?;
                self.db.put_check(self.txn, self.id, &again)?;
                let ids = (c.id, again.id);
                self.db.hand_comments(self.txn, self.id, ids).await?;
                if again.valid {
                    self.out.checks.push(again.id);
                }
                new.checks.retain(|n| n.id != c.id);
                new.checks.push(again);
            }
        }
        self.uses(def, &new).await
    }
}
