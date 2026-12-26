//! `ALTER TABLE` of a divided table, which every partition goes through as well, and of a partition, which
//! alone may not come to differ from its parent.

use std::borrow::Cow;
use std::sync::Arc;

use pscale_sql::utility::{Action, AlterTable};
use pscale_sql::{ColumnDef, SqlError, SqlState};
use pscale_store::Txn;

use super::{Altered, Asker, Change};
use crate::define::{Notice, error};
use crate::divide::no_inherit;
use crate::stored::corrupt;
use crate::table::Table;
use crate::{Database, Error};

/// What an `ALTER TABLE` has made, in the order in which it did.
#[derive(Debug, Default)]
pub(super) struct Made {
    /// The names of the checks and foreign keys.
    pub(super) named: Vec<String>,
    /// The ids of the keys.
    pub(super) keys: Vec<u32>,
}

/// What the parent of a partition went through.
pub(super) struct Follow {
    /// The parent before and after.
    before: Arc<Table>,
    pub(super) after: Arc<Table>,
    /// Its indexes by name, each with the partition's, as they were before.
    links: Vec<(String, String)>,
    /// What it made, the next one last.
    made: Made,
    /// `ALTER TABLE ONLY`: the partitions change only where their rows have to be stored as the parent says.
    only: bool,
}

impl Database {
    /// `ALTER TABLE` of `of`, which is divided, and of its partitions. There is nothing to be done to rows of
    /// its own.
    pub(super) async fn alter_whole(
        &self,
        txn: &Txn,
        a: &AlterTable,
        by: Asker<'_>,
        of: Arc<Table>,
        notices: &mut Vec<Notice>,
    ) -> Result<Vec<Altered>, Error> {
        let id = of.def.id;
        let mut parts = Vec::new();
        for (part, p) in self.parts_of(txn, id).await? {
            let table = Arc::new(self.table(txn, part).await?);
            let name = |(up, own): &(u32, u32)| {
                let (up, own) = (of.index_name(*up)?, table.index_name(*own)?);
                Some((up.to_string(), own.to_string()))
            };
            let links = p.indexes.iter().map(|l| name(l).ok_or_else(corrupt));
            parts.push((links.collect::<Result<Vec<_>, _>>()?, table));
        }
        let only = a.table.only && !parts.is_empty();
        if only {
            let parts: Vec<&Table> = parts.iter().map(|(_, t)| &**t).collect();
            a.steps.iter().try_for_each(|s| alone(&of, &s.1, &parts))?;
        }
        let change = Change::new((self, txn), a, by, (id, Some(Arc::clone(&of))), notices);
        let (_, made) = change.run().await?;
        let after = Arc::new(self.table(txn, id).await?);
        let reversed = |all: &[String]| all.iter().rev().cloned().collect();
        let mut out = Vec::with_capacity(parts.len());
        for (links, table) in parts {
            let (id, group) = (table.def.id, table.group);
            // The parent has said it all.
            let mut said = Vec::new();
            let mut change = Change::new((self, txn), a, by, (id, Some(table)), &mut said);
            change.follow = Some(Follow {
                before: Arc::clone(&of),
                after: Arc::clone(&after),
                links,
                made: Made {
                    named: reversed(&made.named),
                    keys: made.keys.iter().rev().copied().collect(),
                },
                only,
            });
            out.push(change.run().await?.0);
            self.fence(txn, (id, group)).await?;
        }
        self.bump(txn).await?;
        Ok(out)
    }
}

fn invalid(e: String) -> Error {
    error(SqlState::INVALID_TABLE_DEFINITION, e)
}

/// Refuses `step` of `ALTER TABLE ONLY` of a table that has `parts` if they would come to differ from it.
fn alone(of: &Table, step: &Action, parts: &[&Table]) -> Result<(), Error> {
    let hint = |e: SqlError| Err(e.with_hint("Do not specify the ONLY keyword.").into());
    let bad = |e: &str| SqlError::new(SqlState::INVALID_TABLE_DEFINITION, e);
    // Those of its columns that `names` has, one of which may be null in a partition.
    let not_null = |names: &[String]| {
        for name in names {
            let is = |c: &&ColumnDef| !c.is_hidden() && *c.name == **name;
            let lacks = |t: &&&Table| t.def.columns.iter().find(is).is_some_and(|c| !c.not_null);
            if let Some(t) = parts.iter().find(lacks) {
                let detail = format!(
                    "Column \"{name}\" of relation \"{}\" is not already NOT NULL.",
                    t.def.name
                );
                let e = bad("constraint must be added to child tables too");
                return hint(e.with_detail(detail));
            }
        }
        Ok(())
    };
    let remove = "cannot remove constraint from only the partitioned table when partitions exist";
    match step {
        Action::AddColumn { .. } => Err(bad("column must be added to child tables too").into()),
        Action::DropColumn { .. } => hint(bad(
            "cannot drop column from only the partitioned table when partitions exist",
        )),
        Action::Retype(name, _) => {
            let e =
                format!("type of inherited column \"{name}\" must be changed in child tables too");
            Err(bad(&e).into())
        }
        Action::SetNotNull(name) => not_null(std::slice::from_ref(name)),
        Action::AddKey {
            primary: true,
            columns,
            ..
        } => not_null(columns),
        Action::DropNotNull(_) => hint(bad(remove)),
        Action::DropConstraint { name, .. } => {
            let mut all = of.def.checks.iter().map(|c| &c.name);
            let mut foreign = of.foreign.iter().map(|k| &k.name);
            match all.any(|n| n == name) || foreign.any(|n| n == name) {
                true => hint(bad(remove)),
                false => Ok(()),
            }
        }
        Action::AddCheck { .. } => Err(bad("constraint must be added to child tables too").into()),
        Action::Validate(name) if of.def.checks.iter().any(|c| c.name == *name && !c.valid) => {
            Err(bad("constraint must be validated on child tables too").into())
        }
        Action::Validate(name) if of.foreign.iter().any(|k| k.name == *name && !k.valid) => {
            let e = "VALIDATE CONSTRAINT of a foreign key of ONLY a partitioned table";
            Err(SqlError::unsupported(e).into())
        }
        Action::AddForeign(new) => {
            let e = format!(
                "cannot use ONLY for foreign key on partitioned table \"{}\" referencing relation \"{}\"",
                of.def.name, new.of.name
            );
            Err(error(SqlState::WRONG_OBJECT_TYPE, e))
        }
        Action::AddIdentity { .. } => hint(bad(
            "cannot add identity to a column of only the partitioned table",
        )),
        Action::SetIdentity { .. } => hint(bad(
            "cannot change identity column of only the partitioned table",
        )),
        Action::DropIdentity { .. } => hint(bad(
            "cannot drop identity from a column of only the partitioned table",
        )),
        _ => Ok(()),
    }
}

/// The column that `step` names, and what it does to it if a partition may not do that alone.
fn alters(step: &Action) -> Option<(&str, &'static str)> {
    match step {
        Action::DropColumn { column, .. } => Some((column, "drop")),
        Action::Retype(column, _) => Some((column, "alter")),
        _ => None,
    }
}

impl Change<'_> {
    /// Refuses `step` if it would part `table` from its partitions, or from its parent.
    pub(super) fn may(&self, table: &Table, step: &Action) -> Result<(), Error> {
        let def = &table.def;
        let find = |n: &str| {
            def.columns
                .iter()
                .position(|c| !c.is_hidden() && *c.name == *n)
        };
        if let Some(d) = &def.divided {
            if let Some((name, what)) = alters(step)
                && find(name).is_some_and(|at| d.columns.contains(&at))
            {
                return Err(invalid(format!(
                    "cannot {what} column \"{name}\" because it is part of the partition key of relation \"{}\"",
                    def.name
                )));
            }
            if matches!(
                step,
                Action::AddCheck {
                    no_inherit: true,
                    ..
                }
            ) {
                return Err(no_inherit(&def.name));
            }
        }
        let Some(part) = table.part.as_ref().filter(|_| self.follow.is_none()) else {
            return Ok(());
        };
        if let Some((name, what)) = alters(step).filter(|(n, _)| find(n).is_some()) {
            return Err(invalid(format!(
                "cannot {what} inherited column \"{name}\""
            )));
        }
        match step {
            Action::AddColumn { .. } => {
                let e = "cannot add column to a partition";
                Err(error(SqlState::WRONG_OBJECT_TYPE, e.into()))
            }
            Action::DropConstraint { name, .. } => {
                let index = table.indexes.iter().find(|i| i.name == *name).map(|i| i.id);
                let key = table
                    .primary_key_id
                    .filter(|_| table.primary_key_name.as_ref() == Some(name));
                let linked = index.or(key);
                let linked =
                    linked.is_some_and(|id| part.indexes.iter().any(|(_, own)| *own == id));
                // It has none but its parent's.
                if linked || def.checks.iter().any(|c| c.name == *name) {
                    return Err(invalid(format!(
                        "cannot drop inherited constraint \"{name}\" of relation \"{}\"",
                        def.name
                    )));
                }
                Ok(())
            }
            Action::DropNotNull(name)
                if find(name).is_some_and(|at| def.columns[at].not_null)
                    && !table
                        .rows
                        .primary_key
                        .iter()
                        .any(|c| *def.columns[*c].name == **name) =>
            {
                Err(invalid(format!(
                    "column \"{name}\" is marked NOT NULL in parent table"
                )))
            }
            Action::SetNotNull(name) if find(name).is_some_and(|at| !def.columns[at].not_null) => {
                Err(SqlError::unsupported("NOT NULL on a partition alone").into())
            }
            Action::AddCheck { .. } => {
                Err(SqlError::unsupported("a CHECK constraint on a partition alone").into())
            }
            Action::AddKey { primary: true, .. } if table.has_row_id() => {
                Err(SqlError::unsupported("a primary key on a partition alone").into())
            }
            Action::AddIdentity { .. } => Err(invalid(
                "cannot add identity to a column of a partition".into(),
            )),
            Action::SetIdentity { .. } => Err(invalid(
                "cannot change identity column of a partition".into(),
            )),
            Action::DropIdentity { .. } => Err(invalid(
                "cannot drop identity from a column of a partition".into(),
            )),
            _ => Ok(()),
        }
    }

    /// Refuses `step` if it drops or changes a foreign key that `table` has of its parent.
    pub(super) async fn may_unlike(&self, table: &Table, step: &Action) -> Result<(), Error> {
        let (name, drops) = match step {
            Action::DropConstraint { name, .. } => (name, true),
            Action::AlterConstraint { name, .. } => (name, false),
            _ => return Ok(()),
        };
        let has = |t: &Table| t.foreign.iter().any(|k| k.name == *name);
        let Some(part) = table.part.as_ref().filter(|_| self.follow.is_none()) else {
            return Ok(());
        };
        if !has(table) {
            return Ok(());
        }
        let parent = self.db.table(self.txn, part.parent).await?;
        let (own, of) = (&table.def.name, &parent.def.name);
        match (has(&parent), drops) {
            (false, _) => Ok(()),
            (true, true) => Err(invalid(format!(
                "cannot drop inherited constraint \"{name}\" of relation \"{own}\""
            ))),
            (true, false) => {
                let e = format!("cannot alter constraint \"{name}\" on relation \"{own}\"");
                let detail = format!(
                    "Constraint \"{name}\" is derived from constraint \"{name}\" of relation \"{of}\"."
                );
                let hint = "You may alter the constraint it derives from instead.";
                let e = SqlError::new(SqlState::INTERNAL_ERROR, e);
                Err(e.with_detail(detail).with_hint(hint).into())
            }
        }
    }

    /// What `step` is for `table`: for a partition that follows its parent, with the names that this has
    /// given; `None` if there is nothing left to do.
    pub(super) async fn followed<'s>(
        &mut self,
        table: &Table,
        step: &'s Action,
    ) -> Result<Option<Cow<'s, Action>>, Error> {
        let Some(follow) = &mut self.follow else {
            return Ok(Some(Cow::Borrowed(step)));
        };
        if let Action::DropConstraint { name, .. } = step
            && follow.before.primary_key_name.as_ref() == Some(name)
            && !follow.links.iter().any(|(of, _)| of == name)
        {
            // One that it has by its parent's word alone, or that is not a part of the parent's yet.
            if table.primary_key_name.is_some() {
                let e = "dropping a primary key before those of all partitions are attached to it";
                return Err(SqlError::unsupported(e).into());
            }
            self.drop_primary_key(table, false).await?;
            return Ok(None);
        }
        if follow.only {
            match step {
                Action::AddKey {
                    primary: true,
                    columns,
                    at,
                    ..
                } => {
                    let ordinals = self.of.key_columns((columns, *at), true, &table.def)?;
                    self.key_rows(table, None, &ordinals).await?;
                    return Ok(None);
                }
                Action::DropConstraint { .. } | Action::AlterConstraint { .. } => {}
                _ => return Ok(None),
            }
        }
        let mut own = step.clone();
        match &mut own {
            Action::AddCheck { name, .. } => *name = follow.made.named.pop(),
            Action::AddForeign(new) => new.name = follow.made.named.pop(),
            Action::DropConstraint { name, .. } => {
                if !follow.before.has_constraint(name) {
                    return Ok(None);
                }
                let own = follow.links.iter().find(|(of, _)| of == name);
                match own {
                    Some((_, own)) => name.clone_from(own),
                    // Its index is not a part of the parent's yet.
                    None if follow.before.unique_constraints.contains(name) => return Ok(None),
                    None => {}
                }
            }
            Action::AddIdentity { .. }
            | Action::SetIdentity { .. }
            | Action::DropIdentity { .. } => {
                return Ok(None);
            }
            Action::AddKey {
                primary,
                name,
                columns,
                at,
            } => {
                *name = None;
                let of = follow.made.keys.pop().ok_or_else(corrupt)?;
                let ordinals = self.of.key_columns((columns, *at), *primary, &table.def)?;
                let there = match *primary {
                    true => table
                        .primary_key_id
                        .filter(|_| table.rows.primary_key == ordinals),
                    false => {
                        let linked = |id| {
                            follow
                                .links
                                .iter()
                                .any(|(_, n)| table.index_name(id) == Some(n))
                        };
                        let mut all = table.indexes.iter();
                        let alike = all.find(|i| {
                            let is = table.unique_constraints.contains(&i.name);
                            is && i.columns == ordinals && !linked(i.id)
                        });
                        alike.map(|i| i.id)
                    }
                };
                let made = there.is_none();
                if made {
                    let (name, given) = (&*columns, None);
                    self.add_key(table, *primary, given, (name, *at)).await?;
                }
                let own = there.or(self.keys.last().copied()).ok_or_else(corrupt)?;
                self.db.link(self.txn, self.id, of, own).await?;
                return Ok(None);
            }
            _ => return Ok(Some(Cow::Borrowed(step))),
        }
        Ok(Some(Cow::Owned(own)))
    }
}
