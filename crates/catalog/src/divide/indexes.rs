//! The indexes of a divided table and those of its partitions that are their parts. One of the parent's is
//! valid once each partition has its part: until then no plan uses it, as in Postgres (`indisvalid`).

use pscale_sql::utility::TableName;

use super::attach::unfit;
use super::*;
use crate::alter::Asker;
use crate::relations::Kind;

impl Snapshot {
    /// Whether index `id` of `table` has all its entries, and a part in every partition; one of another table
    /// has none to have.
    pub fn is_valid(&self, table: &Table, id: u32) -> bool {
        if table.unready.contains(&id) {
            return false;
        }
        let parts = table.def.divided.iter().flat_map(|d| &d.parts);
        parts.into_iter().all(|p| {
            let part = self.by_id(*p).and_then(|t| t.part.as_ref());
            part.is_some_and(|p| p.index(id).is_some())
        })
    }
}

impl Database {
    /// The index of partition `table` that is to be a part of index `of` of `parent`
    /// (`AttachPartitionEnsureIndexes`): one that is there and alike, or a new one, whose entries are made here
    /// if `made`, which is told of it, says how.
    pub(super) async fn index_part<'s>(
        &self,
        txn: &Txn,
        (parent, of): (&Table, &IndexDef),
        (table, part): (&Table, &Part),
        mut made: impl FnMut(u32) -> Option<Building<'s>> + Send,
    ) -> Result<u32, Error> {
        let constraint = parent.unique_constraints.contains(&of.name);
        let alike = |i: &&IndexDef| {
            let is_free = part.indexes.iter().all(|(_, own)| *own != i.id);
            let has = !constraint || table.unique_constraints.contains(&i.name);
            is_free && has && is_alike(i, of)
        };
        if let Some(i) = table.ready_indexes().find(alike) {
            return Ok(i.id);
        }
        let i = self.name_part(txn, &table.def, parent, of).await?;
        if let Some(by) = made(i.id) {
            self.build(txn, table, &i, by).await?;
        }
        self.put_index(txn, table.def.id, &i, constraint)?;
        Ok(i.id)
    }

    /// `ALTER INDEX of ATTACH PARTITION name` (`ATExecAttachPartitionIdx`).
    pub(crate) async fn attach_index(
        &self,
        txn: &Txn,
        of: &TableName,
        name: &TableName,
        by: &Asker<'_>,
    ) -> Result<(), Error> {
        let found = self.find_index_and_lock(txn, of, by.path, LockMode::Update);
        let Some(found) = found.await? else {
            return Err(self.undefined(txn, "relation", of).await);
        };
        if found.kind() != Kind::Index {
            let e = format!("\"{}\" is not an index", of.name);
            return Err(error(SqlState::WRONG_OBJECT_TYPE, e));
        }
        let parent = self.table(txn, found.table).await?;
        if !parent.is_divided() {
            return Err(unfit("ATTACH PARTITION", of, &found));
        }
        let own = self.find_index_and_lock(txn, name, by.path, LockMode::Update);
        let Some(own) = own.await? else {
            return Err(self.undefined(txn, "relation", name).await);
        };
        if own.kind() != Kind::Index {
            let e = format!("\"{}\" is not an index", name.name);
            return Err(error(SqlState::INVALID_OBJECT_DEFINITION, e));
        }
        let table = self.table(txn, own.table).await?;
        let part = table.part.as_ref();
        let whole = part.and_then(|p| p.indexes.iter().find(|(_, i)| *i == own.id));
        if whole.is_some_and(|(of, _)| *of == found.id) {
            return Ok(());
        }
        let refused = |code, detail: String| {
            let e = format!(
                "cannot attach index \"{}\" as a partition of index \"{}\"",
                name.name, of.name
            );
            Err(SqlError::new(code, e).with_detail(detail).into())
        };
        let part = part.filter(|p| p.parent == parent.def.id);
        let not_ready = SqlState::OBJECT_NOT_IN_PREREQUISITE_STATE;
        if table.unready.contains(&own.id) {
            let d = format!("Index \"{}\" is not valid.", name.name);
            return refused(not_ready, d);
        }
        if part.is_some_and(|p| p.index(found.id).is_some()) {
            let d = format!(
                "Another index is already attached for partition \"{}\".",
                table.def.name
            );
            return refused(not_ready, d);
        }
        if whole.is_some() {
            let d = format!(
                "Index \"{}\" is already attached to another index.",
                name.name
            );
            return refused(not_ready, d);
        }
        if part.is_none() {
            let d = format!(
                "Index \"{}\" is not an index on any partition of table \"{}\".",
                name.name, parent.def.name
            );
            return refused(not_ready, d);
        }
        let differs = SqlState::INVALID_OBJECT_DEFINITION;
        let both = parent.ordered(found.id).zip(table.ordered(own.id));
        if !both.is_some_and(|(a, b)| is_alike(&a, &b)) {
            return refused(differs, "The index definitions do not match.".into());
        }
        if parent.is_constraint(found.id) && !table.is_constraint(own.id) {
            let d = format!(
                "The index \"{}\" belongs to a constraint in table \"{}\" but no constraint exists for index \"{}\".",
                of.name, parent.def.name, name.name
            );
            return refused(differs, d);
        }
        if (parent.primary_key_id == Some(found.id)) != (table.primary_key_id == Some(own.id)) {
            let e = "attaching a primary key and an index to each other";
            return Err(SqlError::unsupported(e).into());
        }
        self.link(txn, table.def.id, found.id, own.id).await?;
        self.fence(txn, (table.def.id, table.group)).await?;
        self.bump(txn).await
    }
}

/// `CompareIndexInfo`.
fn is_alike(a: &IndexDef, b: &IndexDef) -> bool {
    a.columns == b.columns && a.classes == b.classes && a.unique == b.unique
}

impl Table {
    /// Index `id`, which may be the primary key; `None` for a search index.
    fn ordered(&self, id: u32) -> Option<IndexDef> {
        if self.primary_key_id != Some(id) {
            return self.indexes.iter().find(|i| i.id == id).cloned();
        }
        Some(IndexDef {
            id,
            name: String::new(),
            columns: self.rows.primary_key.clone(),
            classes: Vec::new(),
            unique: true,
            moved: 0,
        })
    }

    /// Whether a constraint made index `id`.
    fn is_constraint(&self, id: u32) -> bool {
        let named = self.index_name(id);
        self.primary_key_id == Some(id)
            || named.is_some_and(|n| self.unique_constraints.contains(n))
    }
}
