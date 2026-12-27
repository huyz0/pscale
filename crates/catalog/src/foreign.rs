//! Foreign keys in the catalog (`ATAddForeignKeyConstraint`). One stands with the table whose rows refer,
//! and among what names the table and the index it refers to, so that neither goes without it.

use std::collections::BTreeSet;

use pscale_sql::foreign::{ForeignKey, can_refer};
use pscale_sql::types::type_name;
use pscale_sql::utility::{NewForeign, is_system_column};
use pscale_sql::{SqlError, SqlState, TableDef};
use pscale_store::Txn;
use pscale_txn::LockMode;

use crate::define::error;
use crate::names::candidate_foreign;
use crate::snapshot::Snapshot;
use crate::stored::{FOREIGN, USES, corrupt, id_datum, ordinals, text};
use crate::table::Table;
use crate::{Database, Error};

/// Postgres's `INDEX_MAX_KEYS`.
const MOST_COLUMNS: usize = 32;

fn invalid(message: String) -> Error {
    error(SqlState::INVALID_FOREIGN_KEY, message)
}

/// `transformColumnNameList`.
fn columns_of(table: &TableDef, names: &[String]) -> Result<Vec<usize>, Error> {
    let mut out = Vec::with_capacity(names.len());
    for name in names {
        if is_system_column(name) {
            let e = "system columns cannot be used in foreign keys";
            return Err(error(SqlState::FEATURE_NOT_SUPPORTED, e.into()));
        }
        let mut all = table.columns.iter();
        let at = all.position(|c| !c.is_hidden() && *c.name == **name);
        let at = at.ok_or_else(|| {
            let e =
                format!("column \"{name}\" referenced in foreign key constraint does not exist");
            error(SqlState::UNDEFINED_COLUMN, e)
        })?;
        if out.len() == MOST_COLUMNS {
            let e = format!("cannot have more than {MOST_COLUMNS} keys in a foreign key");
            return Err(error(SqlState::TOO_MANY_COLUMNS, e));
        }
        out.push(at);
    }
    Ok(out)
}

/// `validateFkOnDeleteSetColumns`: which of the `columns` of `table` are `named`.
fn set_columns(table: &TableDef, columns: &[usize], named: &[String]) -> Result<Vec<usize>, Error> {
    let all = columns_of(table, named)?;
    if let Some(i) = all.iter().position(|c| !columns.contains(c)) {
        let e = format!(
            "column \"{}\" referenced in ON DELETE SET action must be part of foreign key",
            named[i]
        );
        return Err(error(SqlState::INVALID_COLUMN_REFERENCE, e));
    }
    let mut seen = BTreeSet::new();
    Ok(all.into_iter().filter(|c| seen.insert(*c)).collect())
}

/// `transformFkeyGetPrimaryKey` and `transformFkeyCheckAttrs`: the columns of `table` that are referred to,
/// and the id of the key over them.
fn key_of(table: &Table, named: &[String]) -> Result<(Vec<usize>, u32), Error> {
    let name = &table.def.name;
    if named.is_empty() {
        let key = table
            .primary_key_id
            .map(|id| (table.rows.primary_key.clone(), id));
        return key.ok_or_else(|| {
            let e = format!("there is no primary key for referenced table \"{name}\"");
            error(SqlState::UNDEFINED_OBJECT, e)
        });
    }
    let columns = columns_of(&table.def, named)?;
    let mut wanted = columns.clone();
    wanted.sort_unstable();
    if wanted.windows(2).any(|w| w[0] == w[1]) {
        let e = "foreign key referenced-columns list must not contain duplicates";
        return Err(invalid(e.into()));
    }
    let same = |of: &[usize]| {
        let mut of = of.to_vec();
        of.sort_unstable();
        of == wanted
    };
    let key = table
        .primary_key_id
        .filter(|_| same(&table.rows.primary_key));
    // As `RelationGetIndexList` has them, by age.
    let unique = { table.ready_indexes() }.filter(|i| i.unique && same(&i.columns));
    let index = unique.map(|i| i.id).chain(key).min();
    let index = index.ok_or_else(|| {
        invalid(format!(
            "there is no unique constraint matching given keys for referenced table \"{name}\""
        ))
    })?;
    Ok((columns, index))
}

/// Refuses a key whose types cannot be compared with those of what it refers to.
pub(crate) fn comparable(k: &ForeignKey, table: &TableDef, of: &TableDef) -> Result<(), Error> {
    for (a, b) in k.columns.iter().zip(&k.keys) {
        let (a, b) = (&table.columns[*a], &of.columns[*b]);
        if !can_refer(a.ty.oid, b.ty.oid)? {
            let e = format!(
                "foreign key constraint \"{}\" cannot be implemented",
                k.name
            );
            let detail = format!(
                "Key columns \"{}\" and \"{}\" are of incompatible types: {} and {}.",
                a.name,
                b.name,
                type_name(a.ty.oid),
                type_name(b.ty.oid)
            );
            let e = SqlError::new(SqlState::DATATYPE_MISMATCH, e).with_detail(detail);
            return Err(e.into());
        }
    }
    Ok(())
}

impl Snapshot {
    /// The foreign keys of all tables.
    pub(crate) fn foreign(&self) -> impl Iterator<Item = &std::sync::Arc<ForeignKey>> {
        self.tables().flat_map(|t| &t.foreign)
    }
}

impl Database {
    /// Writes foreign key `k`, which `before` was.
    pub(crate) fn put_foreign(
        &self,
        txn: &Txn,
        k: &ForeignKey,
        before: Option<&ForeignKey>,
    ) -> Result<(), Error> {
        if let Some(old) = before {
            self.forget_foreign(txn, old)?;
        }
        for of in [k.of, k.index] {
            let row = [id_datum(of), id_datum(k.table), id_datum(k.id)];
            USES.put(txn, self.id(), &row)?;
        }
        use pscale_exec::types::Datum::Bool;
        let row = [
            id_datum(k.table),
            id_datum(k.id),
            text(&k.name),
            ordinals(&k.columns),
            id_datum(k.of),
            ordinals(&k.keys),
            id_datum(k.index),
            Bool(k.full),
            text(k.on_update.letter()),
            text(k.on_delete.letter()),
            ordinals(&k.set),
            Bool(k.deferrable),
            Bool(k.deferred),
            Bool(k.valid),
        ];
        FOREIGN.put(txn, self.id(), &row)
    }

    /// Removes foreign key `k`. Who writes the table it refers to and still knows it looks for it again once
    /// the lock of the table that it is of is theirs.
    pub(crate) fn forget_foreign(&self, txn: &Txn, k: &ForeignKey) -> Result<(), Error> {
        for of in [k.of, k.index] {
            let row = [id_datum(of), id_datum(k.table), id_datum(k.id)];
            txn.write(&USES.key(self.id(), &row)?, None)?;
        }
        let key = FOREIGN.key(self.id(), &[id_datum(k.table), id_datum(k.id)])?;
        Ok(txn.write(&key, None)?)
    }

    /// Removes foreign key `k` of `table`, whose rows nobody writes, and of its partitions.
    pub(crate) async fn forget_foreign_of_all(
        &self,
        txn: &Txn,
        table: &Table,
        k: &ForeignKey,
    ) -> Result<(), Error> {
        let mut all = vec![table.def.id];
        self.with_parts(txn, &mut all).await?;
        for id in all {
            let t = self.table(txn, id).await?;
            if let Some(own) = t.foreign.iter().find(|own| own.name == k.name) {
                self.forget_foreign(txn, own)?;
            }
            self.sweep_comments(txn, id).await?;
            self.fence(txn, (id, t.group)).await?;
        }
        Ok(())
    }

    /// Makes foreign key `new` of `table`, which is locked; its rows are not tested here.
    pub(crate) async fn add_foreign(
        &self,
        txn: &Txn,
        table: &Table,
        new: &NewForeign,
        path: &[String],
    ) -> Result<ForeignKey, Error> {
        let def = &*table.def;
        let name = match &new.name {
            Some(n) if table.has_constraint(n) => {
                return Err(crate::alter::constraint_exists(n, def));
            }
            Some(n) => n.clone(),
            None => {
                let known = Box::pin(Snapshot::newest(txn, self)).await?;
                let columns: Vec<&str> = new.columns.iter().map(|n| &**n).collect();
                let mut names = (0..).map(|n| candidate_foreign(&def.name, &columns, n));
                let free = |n: &String| !known.has_constraint(&def.schema, n);
                names.find(free).unwrap_or_default()
            }
        };
        // Nobody may take a row away before the key is there to stop them.
        let found = self.find_and_lock(txn, &new.of, path, LockMode::NoKeyUpdate);
        let Some(found) = found.await? else {
            return Err(self.undefined(txn, "relation", &new.of).await);
        };
        if !found.is_table() {
            let e = format!("referenced relation \"{}\" is not a table", new.of.name);
            return Err(error(SqlState::WRONG_OBJECT_TYPE, e));
        }
        let of = self.table(txn, found.id).await?;
        if of.is_divided() || of.part.is_some() {
            let e = "a foreign key that refers to a partitioned table or a partition";
            return Err(SqlError::unsupported(e).into());
        }
        let columns = columns_of(def, &new.columns)?;
        let set = set_columns(def, &columns, &new.set)?;
        let (keys, index) = key_of(&of, &new.keys)?;
        if keys.len() != columns.len() {
            let e = "number of referencing and referenced columns for foreign key disagree";
            return Err(invalid(e.into()));
        }
        let k = ForeignKey {
            id: self.take_id(txn)?,
            name,
            table: def.id,
            columns,
            of: found.id,
            keys,
            index,
            full: new.full,
            on_update: new.on_update,
            on_delete: new.on_delete,
            set,
            deferrable: new.deferrable,
            deferred: new.deferred,
            valid: !new.not_valid,
        };
        comparable(&k, def, &of.def)?;
        self.put_foreign(txn, &k, None)?;
        self.fence(txn, (found.id, found.group)).await?;
        Ok(k)
    }

    /// Locks the tables that refer to table `id`, but for itself, against everybody: their writers know how
    /// its rows are stored, and do not lock it.
    pub(crate) async fn lock_referring(&self, txn: &Txn, id: u32) -> Result<(), Error> {
        let mut locked = BTreeSet::from([id]);
        loop {
            let known = Box::pin(Snapshot::newest(txn, self)).await?;
            let refers = known.foreign().filter(|k| k.of == id);
            let next = refers.map(|k| k.table).find(|t| !locked.contains(t));
            let Some(table) = next else {
                return Ok(());
            };
            let group = known.by_id(table).ok_or_else(corrupt)?.group;
            let lock = self.lock_whole(txn, (table, group), LockMode::Update);
            let group = lock.await?;
            self.fence(txn, (table, group)).await?;
            locked.insert(table);
        }
    }
}
