//! Tables that are divided into partitions (decision OQ-102). A partition is a table like any other, with
//! columns, constraints, indexes and a lock of its own, and a row that names its parent and its share. The
//! parent has no rows: a definition of it is carried out for every partition as well. Who writes the rows
//! locks the partitions alone; who defines anything locks the parent first and then all of them.

mod attach;
mod hold;
mod indexes;
mod layout;
mod part;
mod place;

pub use self::part::Part;

use crate::Building;
use pscale_exec::divide::Share;
use pscale_exec::types::Datum;
use pscale_sql::foreign::ForeignKey;
use pscale_sql::utility::{Bound, CreateTable, Lies, key_type};
use pscale_sql::{CheckDef, ColumnDef, IndexDef, Place, SqlError, SqlState, TableDef};
use pscale_store::Txn;
use pscale_txn::LockMode;

use crate::define::{Notice, error, exists, skipped_existing};
use crate::depend::index_called;
use crate::snapshot::Snapshot;
use crate::stored::{
    At, Cursor, DIVIDED, PARTS, PLACES, corrupt, id_datum, number, ordinals, text,
};
use crate::table::Table;
use crate::{Database, Error};

impl Table {
    /// Whether its rows are those of its partitions.
    pub fn is_divided(&self) -> bool {
        self.def.divided.is_some()
    }

    /// The name of index `id`, which may be its primary key.
    pub(crate) fn index_name(&self, id: u32) -> Option<&str> {
        match self.primary_key_id == Some(id) {
            true => self.primary_key_name.as_deref(),
            false => { self.indexes.iter() }
                .find(|i| i.id == id)
                .map(|i| &*i.name),
        }
    }

    /// A key over `columns` tells whether two rows are equal only within a partition.
    pub(crate) fn may_have_key(&self, columns: &[usize], primary: bool) -> Result<(), Error> {
        let Some(d) = &self.def.divided else {
            return Ok(());
        };
        let of = (&*self.def.name, &self.def.columns[..]);
        may_have_key(of, &d.columns, columns, primary)
    }
}

/// The check of `DefineIndex` for a table that is divided by `by`.
pub(crate) fn may_have_key(
    (name, all): (&str, &[ColumnDef]),
    by: &[usize],
    columns: &[usize],
    primary: bool,
) -> Result<(), Error> {
    let Some(lacks) = by.iter().find(|c| !columns.contains(c)) else {
        return Ok(());
    };
    let kind = if primary { "PRIMARY KEY" } else { "UNIQUE" };
    let e = "unique constraint on partitioned table must include all partitioning columns";
    let detail = format!(
        "{kind} constraint on table \"{name}\" lacks column \"{}\" which is part of the partition key.",
        all[*lacks].name
    );
    let e = SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e);
    Err(e.with_detail(detail).into())
}

/// A `CHECK` with `NO INHERIT` of table `name`, whose rows are all its partitions'.
pub(crate) fn no_inherit(name: &str) -> Error {
    let e = format!("cannot add NO INHERIT constraint to partitioned table \"{name}\"");
    error(SqlState::INVALID_TABLE_DEFINITION, e)
}

/// `check_new_partition_bound`: that `new` does not overlap the shares of `parts`, which are in order, and
/// that each modulus stays a factor of the next larger one.
fn fits<N: std::fmt::Display>(
    new: Share,
    name: &str,
    bound: &Bound,
    parts: &[(Share, N)],
) -> Result<(), Error> {
    let bad = |e: String, detail: Option<String>| {
        let mut e = SqlError::new(SqlState::INVALID_OBJECT_DEFINITION, e);
        e.position = bound.position.filter(|_| detail.is_none());
        Err(match detail {
            Some(d) => e.with_detail(d),
            None => e,
        }
        .into())
    };
    let factor = "every hash partition modulus must be a factor of the next larger modulus";
    let next = parts.partition_point(|(s, _)| *s <= new);
    if let Some((s, of)) = next.checked_sub(1).map(|i| &parts[i])
        && !new.modulus.is_multiple_of(s.modulus)
    {
        let (n, m) = (new.modulus, s.modulus);
        let d = format!(
            "The new modulus {n} is not divisible by {m}, the modulus of existing partition \"{of}\"."
        );
        return bad(factor.into(), Some(d));
    }
    if let Some((s, of)) = parts.get(next)
        && s.modulus % new.modulus != 0
    {
        let (n, m) = (new.modulus, s.modulus);
        let d = format!(
            "The new modulus {n} is not a factor of {m}, the modulus of existing partition \"{of}\"."
        );
        return bad(factor.into(), Some(d));
    }
    let most = parts.last().map_or(1, |(s, _)| s.modulus);
    // The first in the order of the remainders of the largest modulus.
    let met = parts.iter().filter(|(s, _)| s.overlaps(new));
    let first = |s: &Share| {
        let from = u64::from(new.remainder % most);
        let mut all = (from..u64::from(most)).step_by(new.modulus as usize);
        all.position(|r| s.has(r))
    };
    let met = met.min_by_key(|(s, _)| first(s).unwrap_or(usize::MAX));
    met.map_or(Ok(()), |(_, of)| {
        bad(
            format!("partition \"{name}\" would overlap partition \"{of}\""),
            None,
        )
    })
}

impl Database {
    /// Writes that table `id` is divided by the hash of `columns`.
    pub(crate) async fn put_divided(
        &self,
        txn: &Txn,
        id: u32,
        columns: &[usize],
    ) -> Result<(), Error> {
        self.raise_format(txn).await?;
        let row = [id_datum(id), text("h"), ordinals(columns)];
        DIVIDED.put(txn, self.id(), &row)
    }

    /// Refuses a partition `name` of table `of` whose share does not fit beside those of the others.
    async fn has_room(
        &self,
        txn: &Txn,
        of: u32,
        (share, name, bound): (Share, &str, &Bound),
    ) -> Result<(), Error> {
        let parts = self.parts_of(txn, of).await?;
        let parts: Vec<_> = parts.iter().map(|(id, p)| (p.share, *id)).collect();
        if fits(share, name, bound, &parts).is_ok() {
            return Ok(());
        }
        // Only the message has their names, each of which takes a look at its whole table.
        let mut named = Vec::with_capacity(parts.len());
        for (s, id) in parts {
            named.push((s, self.table(txn, id).await?.def.name.clone()));
        }
        fits(share, name, bound, &named)
    }

    fn put_part(&self, txn: &Txn, id: u32, p: &Part) -> Result<(), Error> {
        let pairs = p.indexes.iter().map(|(of, own)| format!("{of} {own}"));
        let row = [
            id_datum(id),
            id_datum(p.parent),
            id_datum(p.share.modulus),
            id_datum(p.share.remainder),
            text(&pairs.collect::<Vec<_>>().join(",")),
        ];
        PARTS.put(txn, self.id(), &row)
    }

    /// Every partition of the newest catalog and of this transaction.
    async fn all_parts(&self, txn: &Txn) -> Result<Vec<(u32, Part)>, Error> {
        let rows = PARTS.all(txn, self.id(), At::Latest, None).await?;
        rows.iter().map(Part::read).collect()
    }

    /// The partitions of table `id`, in the order in which Postgres has them.
    pub(crate) async fn parts_of(&self, txn: &Txn, id: u32) -> Result<Vec<(u32, Part)>, Error> {
        let mut all = self.all_parts(txn).await?;
        all.retain(|(_, p)| p.parent == id);
        all.sort_by_key(|(_, p)| p.share);
        Ok(all)
    }

    /// What makes table `id` a partition, if it is one.
    pub(crate) async fn part(&self, txn: &Txn, id: u32) -> Result<Option<Part>, Error> {
        let row = PARTS.latest(txn, self.id(), &[id_datum(id)]).await?;
        row.map(|r| Part::read(r).map(|(_, p)| p)).transpose()
    }

    /// Takes away that table `id` is divided, and that it is a partition.
    pub(crate) fn forget_division(&self, txn: &Txn, table: &Table) -> Result<(), Error> {
        let id = [id_datum(table.def.id)];
        if table.is_divided() {
            txn.write(&DIVIDED.key(self.id(), &id)?, None)?;
        }
        if table.part.is_some() {
            txn.write(&PARTS.key(self.id(), &id)?, None)?;
        }
        Ok(())
    }

    /// Index `old` of table `table` is `new` from now on, or no more, to its parent and to its partitions.
    pub(crate) async fn link_again(
        &self,
        txn: &Txn,
        table: u32,
        old: u32,
        new: Option<u32>,
    ) -> Result<(), Error> {
        for (id, mut p) in self.all_parts(txn).await? {
            let at = |of: u32, own: u32| match (id == table, p.parent == table) {
                (true, _) => own == old,
                (_, true) => of == old,
                _ => false,
            };
            let Some(i) = p.indexes.iter().position(|(of, own)| at(*of, *own)) else {
                continue;
            };
            match new {
                None => drop(p.indexes.remove(i)),
                Some(new) if id == table => p.indexes[i].1 = new,
                Some(new) => p.indexes[i].0 = new,
            }
            self.put_part(txn, id, &p)?;
        }
        Ok(())
    }

    /// Index `own` of partition `id` is the part of index `of` of its parent that is there.
    pub(crate) async fn link(&self, txn: &Txn, id: u32, of: u32, own: u32) -> Result<(), Error> {
        let mut p = self.part(txn, id).await?.ok_or_else(corrupt)?;
        p.indexes.push((of, own));
        self.put_part(txn, id, &p)
    }

    /// `CREATE TABLE ... PARTITION OF`: a table like `parent`, with the rows of `bound`.
    pub(crate) async fn create_partition(
        &self,
        txn: &Txn,
        t: &CreateTable,
        path: &[String],
        seen: Option<&Snapshot>,
    ) -> Result<Option<Notice>, Error> {
        let schema = self.creation_schema(txn, &t.table, path).await?;
        let (schema, name) = (&*schema, &*t.table.name);
        let id = self.take_id(txn)?;
        let free = self.claim(txn, schema, name, id, id).await?;
        if !free && t.if_not_exists {
            self.give_back(txn, id);
            return Ok(Some(skipped_existing(name)));
        }
        let (of, bound) = t.partition_of()?.ok_or_else(corrupt)?;
        let found = self.find_and_lock_parent(txn, &of, path).await?;
        let Some(found) = found else {
            return Err(self.undefined(txn, "relation", &of).await);
        };
        if !found.is_table() {
            let e = format!(
                "inherited relation \"{}\" is not a table or foreign table",
                of.name
            );
            return Err(error(SqlState::WRONG_OBJECT_TYPE, e));
        }
        if !free {
            return Err(exists(name));
        }
        let parent = self.table(txn, found.id).await?;
        if !parent.is_divided() {
            let e = format!("\"{}\" is not partitioned", of.name);
            return Err(error(SqlState::INVALID_OBJECT_DEFINITION, e));
        }
        let share = bound.share()?;
        self.has_room(txn, found.id, (share, name, &bound)).await?;
        let named = t.read_partition()?;
        let lies = match named {
            Some(Lies::Everywhere) => {
                let e = "a partition with a copy in every group";
                return Err(SqlError::unsupported(e).into());
            }
            Some(_) => named,
            None => Some(Lies::In(self.place_of(txn, share).await?)),
        };
        self.put_place(txn, id, (lies, false)).await?;
        let indexes = self.copy(txn, &parent, (id, schema, name), seen).await?;
        let part = Part {
            parent: found.id,
            share,
            indexes,
        };
        self.put_part(txn, id, &part)?;
        self.bump(txn).await?;
        Ok(None)
    }

    /// Defines table `id` like `parent`, and returns its indexes, each beside that of the parent.
    async fn copy(
        &self,
        txn: &Txn,
        parent: &Table,
        (id, schema, name): (u32, &str, &str),
        seen: Option<&Snapshot>,
    ) -> Result<Vec<(u32, u32)>, Error> {
        let of = &*parent.def;
        let mut links = Vec::with_capacity(parent.indexes.len() + 1);
        let mut checks = Vec::with_capacity(of.checks.len());
        for c in &of.checks {
            let check = CheckDef {
                id: self.take_id(txn)?,
                ..c.clone()
            };
            self.put_check(txn, id, &check)?;
            checks.push(check);
        }
        for (i, c) in of.columns.iter().enumerate() {
            self.put_column(txn, id, i, c)?;
        }
        let mut key = (None, None);
        if let Some(of) = parent.primary_key_id {
            let own = self.take_id(txn)?;
            let made_up = (name, &[][..], "pkey");
            let n = self.claim_index(txn, schema, None, made_up, (own, id), &|_| false);
            key = (Some(own), n.await?);
            links.push((of, own));
        }
        let def = TableDef {
            id,
            schema: schema.into(),
            name: name.into(),
            checks,
            indexes: Vec::new(),
            searches: Vec::new(),
            short: None,
            heap: 0,
            divided: None,
            place: Place::Home,
            ..of.clone()
        };
        self.note_uses(txn, &def, false)?;
        self.put_table(
            txn,
            (id, schema, name),
            of.columns.len(),
            (key.0, key.1.as_deref(), &parent.rows.primary_key),
        )?;
        for i in &parent.indexes {
            let own = self.name_part(txn, &def, parent, i).await?;
            self.put_index(txn, id, &own, parent.unique_constraints.contains(&i.name))?;
            links.push((i.id, own.id));
        }
        for k in &parent.foreign {
            let own = ForeignKey {
                id: self.take_id(txn)?,
                table: id,
                ..(**k).clone()
            };
            self.put_foreign(txn, &own, None)?;
        }
        self.hold_used(txn, (None, &def), &[], seen).await?;
        Ok(links)
    }

    /// Has a part of the new index `of` of `parent` in every partition: one that is there and alike, or a new
    /// one.
    pub(crate) async fn index_parts(
        &self,
        txn: &Txn,
        parent: &Table,
        of: &IndexDef,
        by: Building<'_>,
    ) -> Result<(), Error> {
        for (id, part) in self.parts_of(txn, parent.def.id).await? {
            let table = self.table(txn, id).await?;
            let mut built = false;
            let own = self.index_part(txn, (parent, of), (&table, &part), |_| {
                built = true;
                Some(by)
            });
            let own = own.await?;
            if built {
                self.fence(txn, (id, table.group)).await?;
            }
            self.link(txn, id, of.id, own).await?;
        }
        Ok(())
    }

    /// Refuses to drop index `id` of `table`, which is called `name`, if it is a part of the parent's.
    pub(crate) async fn is_whole(
        &self,
        txn: &Txn,
        table: &Table,
        (id, name): (u32, &str),
        path: &[String],
    ) -> Result<(), Error> {
        let Some(part) = &table.part else {
            return Ok(());
        };
        let Some((of, _)) = part.indexes.iter().find(|(_, own)| *own == id) else {
            return Ok(());
        };
        let parent = self.table(txn, part.parent).await?;
        let of = parent.index_name(*of).ok_or_else(corrupt)?;
        let of = index_called(path, &parent.def.schema, of);
        let own = index_called(path, &table.def.schema, name);
        let e = format!("cannot drop {own} because {of} requires it");
        Err(SqlError::new(SqlState::DEPENDENT_OBJECTS_STILL_EXIST, e)
            .with_hint(format!("You can drop {of} instead."))
            .into())
    }

    /// Index `of` of `parent`, which goes, goes from its partitions too.
    pub(crate) async fn forget_parts(&self, txn: &Txn, parent: u32, of: u32) -> Result<(), Error> {
        for (id, part) in self.parts_of(txn, parent).await? {
            let Some(own) = part.index(of) else {
                continue;
            };
            let table = self.table(txn, id).await?;
            let name = table.index_name(own).ok_or_else(corrupt)?;
            self.forget_index(txn, &table, (own, name)).await?;
            self.fence(txn, (id, table.group)).await?;
            self.sweep_comments(txn, id).await?;
        }
        Ok(())
    }

    /// Adds to `all` the partitions of the tables there, each behind its parent.
    pub(crate) async fn with_parts(&self, txn: &Txn, all: &mut Vec<u32>) -> Result<(), Error> {
        let mut at = 0;
        while at < all.len() {
            let parts = self.parts_of(txn, all[at]).await?;
            at += 1;
            let mut next = at;
            for (id, _) in parts {
                if !all.contains(&id) {
                    all.insert(next, id);
                    next += 1;
                }
            }
        }
        Ok(())
    }

    /// Index `of` of `parent` for its partition `def`, under a name that is free.
    pub(crate) async fn name_part(
        &self,
        txn: &Txn,
        def: &TableDef,
        parent: &Table,
        of: &IndexDef,
    ) -> Result<IndexDef, Error> {
        let id = self.take_id(txn)?;
        let columns = of.columns.iter().map(|c| &*def.columns[*c].name);
        let columns: Vec<&str> = columns.collect();
        let label = match parent.unique_constraints.contains(&of.name) {
            true => "key",
            false => "idx",
        };
        for c in &of.columns {
            key_type(def.columns[*c].ty.oid)?;
        }
        let made_up = (&*def.name, &columns[..], label);
        let name = self
            .claim_index(txn, &def.schema, None, made_up, (id, def.id), &|_| false)
            .await?;
        Ok(IndexDef {
            id,
            name: name.ok_or_else(corrupt)?,
            ..of.clone()
        })
    }
}

#[cfg(test)]
mod tests;
