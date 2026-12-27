//! `ATTACH PARTITION` and `DETACH PARTITION` of a table (`ATExecAttachPartition`, `ATExecDetachPartition`).

use std::sync::Arc;

use pscale_sql::utility::{Detached, TableName};
use pscale_store::Chunk;

use super::layout;
use super::*;
use crate::alter::{Altered, Asker, Rewritten};
use crate::key;
use crate::relations::Relation;

fn differs(e: String) -> SqlError {
    SqlError::new(SqlState::DATATYPE_MISMATCH, e)
}

fn unlike(what: &str) -> Error {
    SqlError::unsupported(&format!("attaching a table with {what}")).into()
}

/// The error that relation `name` cannot be a partition, or have one.
pub(crate) fn unfit(action: &str, name: &TableName, found: &Relation) -> Error {
    let e = format!(
        "ALTER action {action} cannot be performed on relation \"{}\"",
        name.name
    );
    let e = SqlError::new(SqlState::WRONG_OBJECT_TYPE, e);
    e.with_detail(found.kind().unfit()).into()
}

fn not_divided(name: &str) -> Error {
    let e = format!("table \"{name}\" is not partitioned");
    error(SqlState::INVALID_OBJECT_DEFINITION, e)
}

/// What `table` may not have at all, whatever its columns are.
fn may_be_part(of: &Table, table: &Table) -> Result<(), Error> {
    let (parent, def) = (&*of.def, &*table.def);
    let name = &def.name;
    if table.part.is_some() {
        let e = format!("\"{name}\" is already a partition");
        return Err(error(SqlState::WRONG_OBJECT_TYPE, e));
    }
    if def.id == parent.id {
        let e = SqlError::new(
            SqlState::DUPLICATE_TABLE,
            "circular inheritance not allowed",
        );
        let detail = format!("\"{name}\" is already a child of \"{name}\".");
        return Err(e.with_detail(detail).into());
    }
    if let Some(c) = def.columns.iter().find(|c| c.identity.is_some()) {
        let e = format!(
            "table \"{name}\" being attached contains an identity column \"{}\"",
            c.name
        );
        let e = SqlError::new(SqlState::OBJECT_NOT_IN_PREREQUISITE_STATE, e);
        let detail = "The new partition may not contain an identity column.";
        return Err(e.with_detail(detail).into());
    }
    for c in def.columns.iter().filter(|c| !c.is_hidden()) {
        if !parent.columns.iter().any(|o| o.name == c.name) {
            let e = format!(
                "table \"{name}\" contains column \"{}\" not found in parent \"{}\"",
                c.name, parent.name
            );
            let detail = "The new partition may contain only the columns present in parent.";
            return Err(differs(e).with_detail(detail).into());
        }
    }
    if !table.copies.is_empty() {
        return Err(unlike("a copy in every group"));
    }
    if table.is_divided() {
        return Err(unlike("partitions of its own"));
    }
    Ok(())
}

/// `MergeAttributesIntoExisting` and `MergeConstraintsIntoExisting`, and what is not supported beyond that.
fn alike(of: &Table, table: &Table) -> Result<(), Error> {
    let (parent, def) = (&*of.def, &*table.def);
    let name = &def.name;
    let (mut last, mut stricter) = (0, false);
    let mut in_order = true;
    for c in parent.columns.iter().filter(|c| !c.is_hidden()) {
        let mut all = def.columns.iter().enumerate();
        let Some((at, own)) = all.find(|(_, o)| o.name == c.name) else {
            let e = format!("child table is missing column \"{}\"", c.name);
            return Err(differs(e).into());
        };
        if own.ty != c.ty {
            let e = format!(
                "child table \"{name}\" has different type for column \"{}\"",
                c.name
            );
            return Err(differs(e).into());
        }
        if c.not_null && !own.not_null {
            let e = format!(
                "column \"{}\" in child table must be marked NOT NULL",
                c.name
            );
            return Err(differs(e).into());
        }
        stricter |= own.not_null && !c.not_null;
        in_order &= at >= last;
        last = at;
    }
    for c in &parent.checks {
        let Some(own) = def.checks.iter().find(|o| o.name == c.name) else {
            let e = format!("child table is missing constraint \"{}\"", c.name);
            return Err(differs(e).into());
        };
        if own.expr != c.expr {
            let e = format!(
                "child table \"{name}\" has different definition for check constraint \"{}\"",
                c.name
            );
            return Err(differs(e).into());
        }
        let conflict = match () {
            () if own.no_inherit => "non-inherited",
            () if c.valid && !own.valid => "NOT VALID",
            () => continue,
        };
        let e = format!(
            "constraint \"{}\" conflicts with {conflict} constraint on child table \"{name}\"",
            c.name
        );
        return Err(error(SqlState::INVALID_OBJECT_DEFINITION, e));
    }
    if !in_order {
        return Err(unlike("its columns in another order"));
    }
    if stricter {
        return Err(unlike(
            "a NOT NULL column that is not so in the partitioned table",
        ));
    }
    if def.checks.len() > parent.checks.len() {
        return Err(unlike(
            "a CHECK constraint that the partitioned table lacks",
        ));
    }
    if !table.has_row_id() && of.has_row_id() {
        return Err(unlike("a primary key that the partitioned table lacks"));
    }
    if !table.has_row_id() && of.rows.primary_key.len() == table.rows.primary_key.len() {
        let names = |t: &Table| -> Vec<_> {
            let key = t.rows.primary_key.iter();
            key.map(|c| t.def.columns[*c].name.clone()).collect()
        };
        if names(of) == names(table) {
            return Ok(());
        }
    }
    if !table.has_row_id() {
        let e = format!("multiple primary keys for table \"{name}\" are not allowed");
        return Err(error(SqlState::INVALID_TABLE_DEFINITION, e));
    }
    Ok(())
}

/// Whether two foreign keys say the same but for their names.
fn is_same_key(a: &ForeignKey, b: &ForeignKey) -> bool {
    let of = |k: &ForeignKey| ForeignKey {
        id: 0,
        table: 0,
        name: String::new(),
        ..k.clone()
    };
    of(a) == of(b)
}

impl Database {
    /// `ATTACH PARTITION name FOR VALUES bound` of `parent`, which is locked: what is left to be done to the
    /// rows of the table.
    pub(crate) async fn attach(
        &self,
        txn: &Txn,
        parent: &Table,
        (name, bound): (&TableName, &Bound),
        by: &Asker<'_>,
    ) -> Result<Altered, Error> {
        if !parent.is_divided() {
            return Err(not_divided(&parent.def.name));
        }
        let share = bound.share()?;
        let found = self.find_and_lock(txn, name, by.path, LockMode::Update);
        let Some(found) = found.await? else {
            return Err(self.undefined(txn, "relation", name).await);
        };
        if !found.is_table() {
            return Err(unfit("ATTACH PARTITION", name, &found));
        }
        let id = found.id;
        let mut table = self.table(txn, id).await?;
        may_be_part(parent, &table)?;
        let known = Box::pin(Snapshot::newest(txn, self)).await?;
        if known.foreign().any(|k| k.of == id) {
            return Err(unlike("rows that a foreign key refers to"));
        }
        let new = (share, &*table.def.name, bound);
        self.has_room(txn, parent.def.id, new).await?;
        alike(parent, &table)?;
        if self.move_unused(txn, &table, share).await? {
            table = self.table(txn, id).await?;
        }
        let mut out = Altered {
            table: id,
            share: parent
                .def
                .divided
                .as_ref()
                .map(|d| (d.columns.clone(), share)),
            ..Altered::default()
        };
        if !layout::is_same(parent, &table) {
            let moved = layout::map(parent, &table);
            out.indexes = self.lay(txn, parent, &table, &moved, by).await?;
            let now = self.table(txn, id).await?;
            out.rewritten = Some(Rewritten {
                rekeyed: table.has_row_id() != now.has_row_id(),
                from: Arc::new(table),
                casts: Vec::new(),
                moved: Some(moved),
            });
            table = now;
        }
        let mut part = Part {
            parent: parent.def.id,
            share,
            indexes: Vec::new(),
        };
        part.indexes
            .extend(parent.primary_key_id.zip(table.primary_key_id));
        self.put_part(txn, id, &part)?;
        for of in &parent.indexes {
            let made = self.index_part(txn, (parent, of), (&table, &part), |i| {
                match &out.rewritten {
                    Some(_) => {
                        out.indexes.push(i);
                        None
                    }
                    None => Some(by.building()),
                }
            });
            part.indexes.push((of.id, made.await?));
            self.put_part(txn, id, &part)?;
        }
        for k in &parent.foreign {
            if let Some(own) = self.refer_as(txn, k, &table).await? {
                out.foreign.extend(k.valid.then_some((id, own)));
            }
        }
        self.sweep_comments(txn, id).await?;
        self.fence(txn, (id, table.group)).await?;
        self.bump(txn).await?;
        Ok(out)
    }

    /// Takes `table` to the group that partitions with `share` go to if it never had rows. One whose rows are
    /// deleted stays, as they are there for an older snapshot.
    async fn move_unused(&self, txn: &Txn, table: &Table, share: Share) -> Result<bool, Error> {
        let group = self.place_of(txn, share).await?;
        if group == table.group {
            return Ok(false);
        }
        let mut prefix = Vec::with_capacity(key::PREFIX);
        let heap = table.rows.stored_under()?;
        key::begin(&mut prefix, self.id(), table.def.id, heap);
        let (start, end) = key::all(&prefix);
        let (start, end) = (start.as_ref().map(|k| &**k), end.as_ref().map(|k| &**k));
        // It is right to a block of each file, so nothing is nothing, and a file with tables on both sides may
        // keep one in place that has nothing.
        if txn.size_at(table.group, start, end).await? > 0 {
            return Ok(false);
        }
        // This transaction's own.
        let mut chunk = Chunk::new();
        let at = txn.at(table.group).await?;
        at.scan_latest(start, end, &mut chunk).await?;
        if !chunk.is_empty() || chunk.more() {
            return Ok(false);
        }
        // Whoever still looks for it there learns that it was defined anew.
        self.fence(txn, (table.def.id, table.group)).await?;
        let id = id_datum(table.def.id);
        match group == self.home() {
            true => txn.write(&PLACES.key(self.id(), &[id])?, None)?,
            false => PLACES.put(txn, self.id(), &[id, number(group)?])?,
        }
        Ok(true)
    }

    /// Gives `table` foreign key `k` of its parent (`CloneFkReferencing`): the id of a new one, and `None` if it
    /// has one alike.
    async fn refer_as(
        &self,
        txn: &Txn,
        k: &ForeignKey,
        table: &Table,
    ) -> Result<Option<u32>, Error> {
        if let Some(own) = table.foreign.iter().find(|o| o.name == k.name)
            && is_same_key(own, k)
        {
            return Ok(None);
        }
        if table.has_constraint(&k.name) {
            let e = format!("another constraint \"{}\" than its parent has", k.name);
            return Err(unlike(&e));
        }
        // Nobody may take a row away before the key is there to stop them.
        let of = self.table(txn, k.of).await?;
        let place = (k.of, of.group);
        self.lock_whole(txn, place, LockMode::NoKeyUpdate).await?;
        let own = ForeignKey {
            id: self.take_id(txn)?,
            table: table.def.id,
            ..k.clone()
        };
        self.put_foreign(txn, &own, None)?;
        self.fence(txn, place).await?;
        Ok(Some(own.id))
    }

    /// `DETACH PARTITION name` of `parent`, which is locked: the partition, which is a table like any other from
    /// now on.
    pub(crate) async fn detach(
        &self,
        txn: &Txn,
        parent: &Table,
        (name, how): (&TableName, Detached),
        path: &[String],
    ) -> Result<Table, Error> {
        if !parent.is_divided() {
            return Err(not_divided(&parent.def.name));
        }
        let found = self.find_and_lock(txn, name, path, LockMode::Update);
        let Some(found) = found.await? else {
            return Err(self.undefined(txn, "relation", name).await);
        };
        let part = self.part(txn, found.id).await?;
        if part.is_none_or(|p| p.parent != parent.def.id) {
            let e = format!(
                "relation \"{}\" is not a partition of relation \"{}\"",
                name.name, parent.def.name
            );
            return Err(error(SqlState::UNDEFINED_TABLE, e));
        }
        if how == Detached::Finalize {
            let e = format!("cannot complete detaching partition \"{}\"", name.name);
            let e = SqlError::new(SqlState::OBJECT_NOT_IN_PREREQUISITE_STATE, e);
            return Err(e
                .with_detail("There's no pending concurrent detach.")
                .into());
        }
        // Whoever takes it for a partition learns that it was defined anew.
        self.fence(txn, (found.id, found.group)).await?;
        let row = PARTS.key(self.id(), &[id_datum(found.id)])?;
        txn.write(&row, None)?;
        self.bump(txn).await?;
        self.table(txn, found.id).await
    }
}
