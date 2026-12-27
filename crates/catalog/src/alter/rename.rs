//! `ALTER ... RENAME` of a relation, a column or a constraint.

use pscale_sql::foreign::ForeignKey;
use pscale_sql::utility::{
    Kind as Called, Rename, Renamed as Part, TableName, is_system_column, renamed,
};
use pscale_sql::{CheckDef, IndexDef, SqlError, SqlState, ViewColumn, ViewDef};
use pscale_store::Txn;
use pscale_txn::LockMode;

use super::{constraint_exists, find_column, not_a};
use crate::define::{Notice, error, exists};
use crate::relations::{Kind, Relation};
use crate::remove::skipped;
use crate::snapshot::Snapshot;
use crate::stored::corrupt;
use crate::table::Table;
use crate::{Database, Error};

fn no_column_named(name: &str) -> Error {
    let e = format!("column \"{name}\" does not exist");
    error(SqlState::UNDEFINED_COLUMN, e)
}

fn taken(name: &str, relation: &str) -> Error {
    let e = format!("column \"{name}\" of relation \"{relation}\" already exists");
    error(SqlState::DUPLICATE_COLUMN, e)
}

fn no_such(constraint: &str, table: &str) -> Error {
    let e = format!("constraint \"{constraint}\" for table \"{table}\" does not exist");
    error(SqlState::UNDEFINED_OBJECT, e)
}

impl Database {
    /// `ALTER ... RENAME`.
    pub async fn rename(
        &self,
        txn: &Txn,
        r: &Rename,
        path: &[String],
    ) -> Result<Option<Notice>, Error> {
        let Some(found) = self.find_any_and_lock(txn, &r.relation, path).await? else {
            if r.if_exists {
                return Ok(Some(skipped(&r.relation)));
            }
            return Err(self.undefined(txn, "relation", &r.relation).await);
        };
        match &r.part {
            Part::Whole => {
                // Postgres lets the others be used for any relation.
                match r.of {
                    Called::Sequence if found.kind() != Kind::Sequence => {
                        return Err(not_a(&r.relation, "a sequence"));
                    }
                    Called::View if found.kind() != Kind::View => {
                        return Err(not_a(&r.relation, "a view"));
                    }
                    Called::Materialized if found.kind() != Kind::Materialized => {
                        return Err(not_a(&r.relation, "a materialized view"));
                    }
                    _ => {}
                }
                let name = (&*r.relation.name, &*r.to);
                self.rename_relation(txn, &found, name).await?;
            }
            _ if found.kind() == Kind::Sequence => {
                let e = format!("cannot rename columns of relation \"{}\"", r.relation.name);
                return Err(SqlError::new(SqlState::WRONG_OBJECT_TYPE, e)
                    .with_detail(found.kind().unfit())
                    .into());
            }
            Part::Column(from) if found.kind() == Kind::View => {
                let v = self.view(txn, found.id).await?;
                self.rename_view_column(txn, &v, from, &r.to)?;
            }
            Part::Column(_) if !found.has_rows() => {
                return Err(SqlError::unsupported("renaming a column of an index").into());
            }
            Part::Column(from) => {
                let table = self.table(txn, found.id).await?;
                if table.part.is_some() && column_of(&table, from) {
                    let e = format!("cannot rename inherited column \"{from}\"");
                    return Err(error(SqlState::INVALID_TABLE_DEFINITION, e));
                }
                let mut parts = self.parts_of(txn, found.id).await?;
                if r.relation.only && !parts.is_empty() {
                    let e =
                        format!("inherited column \"{from}\" must be renamed in child tables too");
                    return Err(error(SqlState::INVALID_TABLE_DEFINITION, e));
                }
                // A name that is taken is told of the oldest partition.
                parts.sort_by_key(|(id, _)| *id);
                for (id, _) in parts {
                    let part = self.table(txn, id).await?;
                    self.rename_column(txn, &part, from, &r.to)?;
                    self.fence(txn, (id, part.group)).await?;
                }
                self.rename_column(txn, &table, from, &r.to)?;
            }
            Part::Constraint(from) => {
                let name = (&*r.relation.name, &**from);
                self.rename_constraint(txn, &found, name, &r.to).await?;
            }
        }
        self.changed(txn, &found).await?;
        Ok(None)
    }

    /// Finds a relation of any kind and locks it; an index by its table.
    async fn find_any_and_lock(
        &self,
        txn: &Txn,
        name: &TableName,
        path: &[String],
    ) -> Result<Option<Relation>, Error> {
        loop {
            let Some(found) = self.find(txn, name, path).await? else {
                return Ok(None);
            };
            if self
                .still(txn, name, path, &found, LockMode::Update)
                .await?
            {
                return Ok(Some(found));
            }
        }
    }

    /// `RenameRelationInternal`.
    async fn rename_relation(
        &self,
        txn: &Txn,
        of: &Relation,
        (from, to): (&str, &str),
    ) -> Result<(), Error> {
        if !{ self.claim(txn, &of.schema, to, of.id, of.written()) }.await? {
            return Err(exists(to));
        }
        self.release(txn, &of.schema, from).await?;
        if of.kind() == Kind::Sequence {
            let known = Snapshot::newest(txn, self).await?;
            let mut s = (**known.sequence_by_id(of.id).ok_or_else(corrupt)?).clone();
            s.name = to.into();
            return self.put_sequence(txn, &s, s.owner);
        }
        if of.kind() == Kind::View {
            let mut v = (*self.view(txn, of.id).await?).clone();
            v.name = to.into();
            return self.put_view(txn, &v);
        }
        let table = self.table(txn, of.table).await?;
        if of.has_rows() {
            return self.put_named(txn, &table, to, table.primary_key_name.as_deref());
        }
        let constraint = |n| {
            let foreign = table.foreign.iter().any(|k| k.name == n);
            foreign || table.def.checks.iter().any(|c| c.name == n)
        };
        if table.primary_key_id == Some(of.id) {
            if constraint(to) {
                return Err(constraint_exists(to, &table.def));
            }
            return self.put_named(txn, &table, &table.def.name, Some(to));
        }
        if let Some(i) = table.indexes.iter().find(|i| i.id == of.id) {
            let of_constraint = table.unique_constraints.contains(from);
            if of_constraint && constraint(to) {
                return Err(constraint_exists(to, &table.def));
            }
            let i = IndexDef {
                name: to.into(),
                ..i.clone()
            };
            return self.put_index(txn, of.table, &i, of_constraint);
        }
        let mut i = { table.searches.iter() }
            .find(|i| i.id == of.id)
            .ok_or_else(corrupt)?
            .clone();
        i.name = to.into();
        self.put_search(txn, of.table, &i)
    }

    /// Writes the row of `table` with other names.
    pub(super) fn put_named(
        &self,
        txn: &Txn,
        table: &Table,
        name: &str,
        key_name: Option<&str>,
    ) -> Result<(), Error> {
        let def = &table.def;
        self.put_table(
            txn,
            (def.id, &def.schema, name),
            def.columns.len(),
            (table.primary_key_id, key_name, &table.rows.primary_key),
        )
    }

    /// The same of a view, whose query's own names stay as they are.
    fn rename_view_column(
        &self,
        txn: &Txn,
        v: &ViewDef,
        from: &str,
        to: &str,
    ) -> Result<(), Error> {
        let at = v.columns.iter().position(|c| *c.name == *from);
        let at = at.ok_or_else(|| no_column_named(from))?;
        if v.columns.iter().any(|c| *c.name == *to) {
            return Err(taken(to, &v.name));
        }
        let new = ViewColumn {
            name: to.into(),
            ..v.columns[at].clone()
        };
        let mut v = v.clone();
        v.columns[at] = new;
        self.put_column(txn, v.id, at, &v.as_table().columns[at])
    }

    /// `renameatt_internal`.
    fn rename_column(&self, txn: &Txn, table: &Table, from: &str, to: &str) -> Result<(), Error> {
        let def = &table.def;
        let at = find_column(def, from, "rename")?;
        let at = at.ok_or_else(|| no_column_named(from))?;
        if is_system_column(to) {
            let e = format!("column name \"{to}\" conflicts with a system column name");
            return Err(error(SqlState::DUPLICATE_COLUMN, e));
        }
        if def.columns.iter().any(|c| *c.name == *to) {
            return Err(taken(to, &def.name));
        }
        for c in &def.checks {
            let expr = renamed(c, from, to)?;
            if expr != c.expr {
                self.put_check(txn, def.id, &CheckDef { expr, ..c.clone() })?;
            }
        }
        let mut column = def.columns[at].clone();
        column.name = to.into();
        self.put_column(txn, def.id, at, &column)
    }

    /// `rename_constraint_internal`: that of a key is its index's name.
    async fn rename_constraint(
        &self,
        txn: &Txn,
        of: &Relation,
        (relation, from): (&str, &str),
        to: &str,
    ) -> Result<(), Error> {
        if of.kind() == Kind::View {
            return Err(no_such(from, relation));
        }
        let table = self.table(txn, of.table).await?;
        let known = of.is_table() && table.has_constraint(from);
        if !known {
            return Err(no_such(from, relation));
        }
        let of_rows = |t: &Table, n: &str| {
            t.def.checks.iter().any(|c| c.name == n) || t.foreign.iter().any(|k| k.name == n)
        };
        if let Some(p) = &table.part
            && of_rows(&table, from)
            && of_rows(&self.table(txn, p.parent).await?, from)
        {
            let e = format!("cannot rename inherited constraint \"{from}\"");
            return Err(error(SqlState::INVALID_TABLE_DEFINITION, e));
        }
        if of_rows(&table, from) {
            for (id, _) in self.parts_of(txn, of.id).await? {
                let part = self.table(txn, id).await?;
                self.rename_check(txn, &part, from, to)?;
                self.fence(txn, (id, part.group)).await?;
            }
            return self.rename_check(txn, &table, from, to);
        }
        let index = table.indexes.iter().find(|i| i.name == from);
        let id = index.map(|i| i.id).or(table.primary_key_id);
        let index = Relation {
            schema: of.schema.clone(),
            id: id.ok_or_else(corrupt)?,
            table: of.table,
            group: of.group,
            materialized: false,
        };
        self.rename_relation(txn, &index, (from, to)).await
    }

    /// The same of one of `table` that is not an index's.
    fn rename_check(&self, txn: &Txn, table: &Table, from: &str, to: &str) -> Result<(), Error> {
        if let Some(c) = table.def.checks.iter().find(|c| c.name == from) {
            if table.has_constraint(to) {
                return Err(constraint_exists(to, &table.def));
            }
            let c = CheckDef {
                name: to.into(),
                ..c.clone()
            };
            return self.put_check(txn, table.def.id, &c);
        }
        if let Some(k) = table.foreign.iter().find(|k| k.name == from) {
            if table.has_constraint(to) {
                return Err(constraint_exists(to, &table.def));
            }
            let new = ForeignKey {
                name: to.into(),
                ..(**k).clone()
            };
            return self.put_foreign(txn, &new, Some(k));
        }
        Err(corrupt())
    }
}

/// Whether `table` has a column that is called `name`.
fn column_of(table: &Table, name: &str) -> bool {
    table
        .def
        .columns
        .iter()
        .any(|c| !c.is_hidden() && *c.name == *name)
}
