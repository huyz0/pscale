//! What uses what: a relation that a default or a `CHECK` names by its number is not dropped
//! without them (`dependency.c`).

use std::collections::BTreeSet;

use pscale_exec::func::quote_ident;
use pscale_exec::types::Datum;
use pscale_sql::{ColumnDef, SequenceDef, SequenceOwner, SqlError, SqlState, TableDef, uses};
use pscale_store::Txn;
use pscale_txn::LockMode;

use crate::define::Notice;
use crate::snapshot::Snapshot;
use crate::stored::{At, CHECKS, COLUMNS, Cursor, FIRST_ID, USES, corrupt, id_datum, text};
use crate::{Database, Error};

/// The default or the `CHECK` of a table that names a relation.
pub(crate) struct Dependent {
    table: u32,
    part: u32,
    /// How messages call it.
    what: String,
    /// The relation, likewise.
    of: String,
    /// Whether it is a foreign key.
    foreign: bool,
}

impl Dependent {
    /// Orders foreign keys by age, after the rest.
    pub(crate) fn age(&self) -> Option<u32> {
        self.foreign.then_some(self.part)
    }

    /// A foreign key depends on the columns too, of which `column` goes.
    pub(crate) fn through(&mut self, column: &str) {
        if self.foreign {
            self.of = column.to_string();
        }
    }
}

/// A relation's name in a message: with its schema, unless `path` leads to it.
pub(crate) fn shown(path: &[String], schema: &str, name: &str) -> String {
    match path.iter().any(|s| s == schema) {
        true => quote_ident(name),
        false => format!("{}.{}", quote_ident(schema), quote_ident(name)),
    }
}

/// How messages call index `name`.
pub(crate) fn index_called(path: &[String], schema: &str, name: &str) -> String {
    format!("index {}", shown(path, schema, name))
}

fn is_check(part: u32) -> bool {
    part >= FIRST_ID
}

fn in_the_way(message: String) -> SqlError {
    SqlError::new(SqlState::DEPENDENT_OBJECTS_STILL_EXIST, message)
}

impl Database {
    pub(crate) fn put_column(
        &self,
        txn: &Txn,
        table: u32,
        ordinal: usize,
        c: &ColumnDef,
    ) -> Result<(), Error> {
        let row = [
            id_datum(table),
            Datum::Int4(i32::try_from(ordinal).map_err(|_| corrupt())?),
            text(&c.name),
            id_datum(c.ty.oid),
            Datum::Int4(c.ty.typmod),
            Datum::Bool(c.not_null),
            c.default.as_deref().map_or(Datum::Null, text),
        ];
        COLUMNS.put(txn, self.id(), &row)
    }

    /// Notes what the expressions of a table name, or that they are gone.
    pub(crate) fn note_uses(&self, txn: &Txn, table: &TableDef, gone: bool) -> Result<(), Error> {
        for u in uses(table)? {
            let row = [id_datum(u.of), id_datum(table.id), id_datum(u.part)];
            match gone {
                true => txn.write(&USES.key(self.id(), &row)?, None)?,
                false => USES.put(txn, self.id(), &row)?,
            }
        }
        Ok(())
    }

    /// Locks the relations that `new` names and `old` does not, but for those `made` with it, so that
    /// nobody drops one before this transaction is over: who does then finds what
    /// [`note_uses`](Self::note_uses) notes. An error if one that was `seen`, in the catalog that names
    /// were looked up in, goes before it is locked (`dependencyLockAndCheckObject`); a number that no
    /// relation has is nobody's.
    pub(crate) async fn hold_used(
        &self,
        txn: &Txn,
        (old, new): (Option<&TableDef>, &TableDef),
        made: &[u32],
        seen: Option<&Snapshot>,
    ) -> Result<(), Error> {
        let of = |t: &TableDef| -> Result<BTreeSet<u32>, Error> {
            Ok(uses(t)?.into_iter().map(|u| u.of).collect())
        };
        let mut wanted = of(new)?;
        if !wanted.is_empty() {
            let known = old.map(of).transpose()?.unwrap_or_default();
            wanted.retain(|id| !known.contains(id) && !made.contains(id) && *id != new.id);
        }
        if wanted.is_empty() {
            return Ok(());
        }
        // What is locked for each: an index has the lock of its table.
        let lock = |known: &Snapshot, id: u32| match known.table_of(id) {
            Some(t) => Some((t.def.id, t.group)),
            None => known.sequence_by_id(id).map(|_| (id, self.home())),
        };
        let has = |known: &Snapshot, id: &u32| lock(known, *id).is_some();
        let known = Snapshot::newest(txn, self).await?;
        wanted.retain(|id| has(&known, id) || seen.is_some_and(|s| has(s, id)));
        if wanted.is_empty() {
            return Ok(());
        }
        for of in wanted.iter().filter_map(|id| lock(&known, *id)) {
            self.lock_table(txn, of, LockMode::Share).await?;
        }
        // A lock may have been waited for.
        let known = Snapshot::newest(txn, self).await?;
        if !wanted.iter().all(|id| has(&known, id)) {
            let e = "referenced relation was concurrently dropped";
            return Err(SqlError::new(SqlState::UNDEFINED_OBJECT, e).into());
        }
        Ok(())
    }

    /// Locks the tables that name relation `id`, but for those `gone`, and waits for who changes them.
    async fn lock_users(&self, txn: &Txn, id: u32, gone: &[u32]) -> Result<(), Error> {
        let mut locked = BTreeSet::new();
        loop {
            let before = locked.len();
            for row in USES.all(txn, self.id(), At::Latest, Some(id)).await?.iter() {
                let mut c = Cursor::new(row);
                c.id()?;
                let table = c.id()?;
                if !gone.contains(&table) && locked.insert(table) {
                    let group = self.group_of(txn, table).await?;
                    self.lock_table(txn, (table, group), LockMode::Update)
                        .await?;
                }
            }
            // Those that another transaction has dropped or changed meanwhile are read again.
            if locked.len() == before {
                return Ok(());
            }
        }
    }

    /// What names the relations `of`, each with how messages call it, but for what `gone` tables
    /// have: in the order of `reportDependentObjects`.
    pub(crate) async fn uses_of(
        &self,
        txn: &Txn,
        of: &[(u32, String)],
        gone: &[u32],
        path: &[String],
    ) -> Result<Vec<Dependent>, Error> {
        let mut out: Vec<Dependent> = Vec::new();
        for (id, name) in of {
            let from = out.len();
            self.lock_users(txn, *id, gone).await?;
            for row in USES
                .all(txn, self.id(), At::Latest, Some(*id))
                .await?
                .iter()
            {
                let mut c = Cursor::new(row);
                c.id()?;
                let (table, part) = (c.id()?, c.id()?);
                let known = out.iter().any(|d| (d.table, d.part) == (table, part));
                if known || gone.contains(&table) {
                    continue;
                }
                let one = self.table(txn, table).await?;
                let def = &one.def;
                let on = format!("table {}", shown(path, &def.schema, &def.name));
                let what = if is_check(part) {
                    let check = def.checks.iter().find(|c| c.id == part);
                    let foreign = one.foreign.iter().find(|k| k.id == part);
                    let name = check.map(|c| &c.name).or(foreign.map(|k| &k.name));
                    let name = name.ok_or_else(corrupt)?;
                    format!("constraint {name} on {on}")
                } else {
                    let column = def.columns.get(part as usize).ok_or_else(corrupt)?;
                    format!("default value for column {} of {on}", column.name)
                };
                out.push(Dependent {
                    table,
                    part,
                    what,
                    of: name.clone(),
                    foreign: one.foreign.iter().any(|k| k.id == part),
                });
            }
            // What names the last of them comes first.
            out[from..].reverse();
        }
        out.reverse();
        Ok(out)
    }

    /// `reportDependentObjects`: with `cascade`, removes the `dependents` of what is `dropped`;
    /// without, refuses if there are any.
    pub(crate) async fn let_go(
        &self,
        txn: &Txn,
        cascade: bool,
        dropped: &[String],
        dependents: &[Dependent],
        notices: &mut Vec<Notice>,
    ) -> Result<(), Error> {
        if dependents.is_empty() {
            return Ok(());
        }
        let lines = |f: fn(&Dependent) -> String| {
            let all: Vec<String> = dependents.iter().map(f).collect();
            all.join("\n")
        };
        if !cascade {
            let e = match dropped {
                [one] => format!("cannot drop {one} because other objects depend on it"),
                _ => {
                    "cannot drop desired object(s) because other objects depend on them".to_string()
                }
            };
            return Err(in_the_way(e)
                .with_detail(lines(|d| format!("{} depends on {}", d.what, d.of)))
                .with_hint("Use DROP ... CASCADE to drop the dependent objects too.")
                .into());
        }
        let cascades = |d: &Dependent| format!("drop cascades to {}", d.what);
        notices.push(match dependents {
            [one] => Notice::plain(cascades(one)),
            all => Notice {
                detail: Some(lines(cascades)),
                ..Notice::plain(format!("drop cascades to {} other objects", all.len()))
            },
        });
        for d in dependents {
            let group = self.group_of(txn, d.table).await?;
            let table = self.table(txn, d.table).await?;
            if let Some(k) = table.foreign.iter().find(|k| k.id == d.part) {
                self.forget_foreign(txn, k)?;
                self.fence(txn, (d.table, group)).await?;
                continue;
            }
            let mut def = (*table.def).clone();
            self.note_uses(txn, &def, true)?;
            if is_check(d.part) {
                def.checks.retain(|c| c.id != d.part);
                let key = [id_datum(d.table), id_datum(d.part)];
                txn.write(&CHECKS.key(self.id(), &key)?, None)?;
            } else {
                let at = d.part as usize;
                let column = def.columns.get_mut(at).ok_or_else(corrupt)?;
                column.default = None;
                self.put_column(txn, d.table, at, column)?;
            }
            self.note_uses(txn, &def, false)?;
            self.fence(txn, (d.table, group)).await?;
        }
        Ok(())
    }

    /// The error that the identity column that owns `s` needs it.
    pub(crate) async fn needed(
        &self,
        txn: &Txn,
        s: &SequenceDef,
        owner: SequenceOwner,
        path: &[String],
    ) -> Result<Error, Error> {
        let def = self.table(txn, owner.table).await?.def;
        let column = def.columns.get(owner.column).ok_or_else(corrupt)?;
        let on = shown(path, &def.schema, &def.name);
        let on = format!("column {} of table {on}", column.name);
        let name = shown(path, &s.schema, &s.name);
        let e = in_the_way(format!(
            "cannot drop sequence {name} because {on} requires it"
        ));
        Ok(e.with_hint(format!("You can drop {on} instead.")).into())
    }
}
