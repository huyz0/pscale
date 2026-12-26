//! `CREATE VIEW` and `DROP VIEW`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use pscale_exec::types::Datum;
use pscale_sql::types::type_name_with_typmod;
use pscale_sql::utility::{CreateView, Drop, NewView, TableName};
use pscale_sql::{
    CheckOption, ColumnDef, Needed, SqlError, SqlState, StoodFor, ViewColumn, ViewDef, ViewOptions,
};
use pscale_store::Txn;
use pscale_txn::LockMode;

use crate::define::{Notice, error, exists};
use crate::depend::shown;
use crate::relations::{Kind, VIEW};
use crate::remove::unfit;
use crate::snapshot::Snapshot;
use crate::stored::{
    At, COLUMNS, Cursor, NAMES, USES, VIEW_USES, VIEWS, corrupt, id_datum, number, text,
};
use crate::{Database, Error};

/// How many columns a view may have.
const MAX_COLUMNS: usize = 1_600;

/// The views of a catalog.
#[derive(Debug, Default)]
pub(crate) struct Views {
    ids: BTreeMap<u32, Arc<ViewDef>>,
    names: BTreeMap<String, BTreeMap<String, u32>>,
    /// What each needs of which relations; not there if one view alone was read.
    needs: BTreeMap<u32, Vec<(u32, Needed)>>,
}

/// `all` as one text, from which [`apart`] gets each whatever is in it.
fn together<'a>(all: impl IntoIterator<Item = &'a str>) -> Datum {
    let mut out = String::new();
    for one in all {
        out.push_str(&one.len().to_string());
        out.push(':');
        out.push_str(one);
    }
    text(&out)
}

fn apart(mut all: &str) -> Result<Vec<&str>, Error> {
    let mut out = Vec::new();
    while !all.is_empty() {
        let (len, rest) = all.split_once(':').ok_or_else(corrupt)?;
        let len = len.parse().map_err(|_| corrupt())?;
        let (one, rest) = rest.split_at_checked(len).ok_or_else(corrupt)?;
        out.push(one);
        all = rest;
    }
    Ok(out)
}

impl Views {
    /// Reads them, or view `only`; their columns are taken from `columns`.
    pub(crate) async fn load(
        txn: &Txn,
        db: u64,
        (at, only): (At, Option<u32>),
        columns: &mut BTreeMap<u32, Vec<ColumnDef>>,
    ) -> Result<Views, Error> {
        let mut out = Views::default();
        let mut names: BTreeMap<u32, Vec<StoodFor>> = BTreeMap::new();
        for row in NAMES.all(txn, db, at, only).await?.iter() {
            let mut c = Cursor::new(row);
            let of = names.entry(c.id()?).or_default();
            if usize::try_from(c.int()?) != Ok(of.len()) {
                return Err(corrupt());
            }
            of.push(StoodFor {
                schema: c.text()?,
                name: c.text()?,
                id: c.id()?,
                columns: apart(&c.text()?)?.into_iter().map(Arc::from).collect(),
            });
        }
        for row in VIEWS.all(txn, db, at, only).await?.iter() {
            let mut c = Cursor::new(row);
            let id = c.id()?;
            let own = columns.remove(&id).unwrap_or_default();
            let (schema, name, query) = (c.text()?, c.text()?, c.text()?);
            let path = c.text()?;
            let of = out.names.entry(schema.clone()).or_default();
            of.insert(name.clone(), id);
            let own = own.into_iter().map(|c| ViewColumn {
                name: c.name,
                ty: c.ty,
                default: c.default,
            });
            let view = ViewDef {
                id,
                schema,
                name,
                query,
                search_path: apart(&path)?.into_iter().map(String::from).collect(),
                columns: own.collect(),
                stood_for: names.remove(&id).unwrap_or_default(),
                options: ViewOptions {
                    barrier: c.flag_or_null()?,
                    invoker: c.flag_or_null()?,
                    check: match c.text_or_null()? {
                        Some(name) => Some(CheckOption::named(&name).ok_or_else(corrupt)?),
                        None => None,
                    },
                },
            };
            out.ids.insert(id, Arc::new(view));
        }
        if !names.is_empty() {
            return Err(corrupt());
        }
        if only.is_none() && !out.ids.is_empty() {
            for row in USES.all(txn, db, at, None).await?.iter() {
                let mut c = Cursor::new(row);
                let (of, view, part) = (c.id()?, c.id()?, c.long()?);
                if let Some(needed) = needed_as(part)? {
                    out.needs.entry(view).or_default().push((of, needed));
                }
            }
        }
        Ok(out)
    }

    pub(crate) fn by_id(&self, id: u32) -> Option<&Arc<ViewDef>> {
        self.ids.get(&id)
    }

    /// What view `id` needs of which relations, in their order.
    pub(crate) fn needs(&self, id: u32) -> &[(u32, Needed)] {
        self.needs.get(&id).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn find(&self, schema: &str, name: &str) -> Option<&Arc<ViewDef>> {
        self.by_id(*self.names.get(schema)?.get(name)?)
    }

    pub(crate) fn all(&self) -> impl ExactSizeIterator<Item = &Arc<ViewDef>> {
        self.ids.values()
    }
}

/// `checkViewColumns`: a view that is replaced keeps its columns.
fn check_columns(old: &[ViewColumn], new: &[ViewColumn]) -> Result<(), Error> {
    let bad = |e: String| SqlError::new(SqlState::INVALID_TABLE_DEFINITION, e);
    if new.len() < old.len() {
        return Err(bad("cannot drop columns from view".into()).into());
    }
    for (old, new) in old.iter().zip(new) {
        if old.name != new.name {
            let e = format!(
                "cannot change name of view column \"{}\" to \"{}\"",
                old.name, new.name
            );
            let hint =
                "Use ALTER VIEW ... RENAME COLUMN ... to change name of view column instead.";
            return Err(bad(e).with_hint(hint).into());
        }
        if (old.ty.oid, old.ty.typmod) != (new.ty.oid, new.ty.typmod) {
            let [from, to] = [old, new].map(|c| type_name_with_typmod(c.ty));
            let e = format!(
                "cannot change data type of view column \"{}\" from {from} to {to}",
                old.name
            );
            return Err(bad(e).into());
        }
    }
    Ok(())
}

/// How messages call a view.
pub(crate) fn view_called(path: &[String], v: &ViewDef) -> String {
    format!("view {}", shown(path, &v.schema, &v.name))
}

/// The last column of a row of [`USES`] for what a view needs of a relation.
pub(crate) fn part_of(needed: Needed) -> Result<u64, Error> {
    let part = match needed {
        Needed::Whole => 0,
        Needed::Key => u32::MAX,
        Needed::Column(at) => u32::try_from(at + 1).map_err(|_| corrupt())?,
    };
    Ok(VIEW_USES + u64::from(part))
}

/// What a view needs by the last column of such a row; none in a row that is not a view's.
fn needed_as(part: u64) -> Result<Option<Needed>, Error> {
    let Some(part) = part.checked_sub(VIEW_USES) else {
        return Ok(None);
    };
    Ok(Some(match u32::try_from(part).map_err(|_| corrupt())? {
        0 => Needed::Whole,
        u32::MAX => Needed::Key,
        n => Needed::Column(n as usize - 1),
    }))
}

impl Database {
    /// View `id` in the newest catalog and this transaction's own changes.
    pub(crate) async fn view(&self, txn: &Txn, id: u32) -> Result<Arc<ViewDef>, Error> {
        let one = Snapshot::load(txn, self, At::Latest, Some(id), 0).await?;
        one.view_with(id).cloned().ok_or_else(corrupt)
    }

    /// Locks the relations that `new` names, as `seen` has them, so that they stay what they are until
    /// this transaction is over. If the catalog is another once that is done, the view has to be read
    /// again.
    pub async fn hold_needed(
        &self,
        txn: &Txn,
        new: &NewView,
        seen: &Snapshot,
    ) -> Result<(), Error> {
        let ids: BTreeSet<u32> = new.query.needs.iter().map(|(id, _)| *id).collect();
        let locks: BTreeSet<_> = ids
            .iter()
            .filter_map(|id| self.lock_of(seen, *id))
            .collect();
        for of in locks {
            // Rows may be written meanwhile, and an index made.
            self.lock_table(txn, of, LockMode::KeyShare).await?;
        }
        Ok(())
    }

    /// `CREATE VIEW` of `new`, which is `v` read by what [`Self::hold_needed`] holds.
    pub async fn create_view(
        &self,
        txn: &Txn,
        v: &CreateView,
        new: &NewView,
        path: &[String],
    ) -> Result<(), Error> {
        // It is not told where a view's schema is written.
        let mut name = TableName {
            position: None,
            ..v.name.clone()
        };
        name.schema = Some(self.creation_schema(txn, &name, path).await?);
        let columns = &new.query.columns;
        if columns.len() > MAX_COLUMNS {
            let e = format!("tables can have at most {MAX_COLUMNS} columns");
            return Err(error(SqlState::TOO_MANY_COLUMNS, e));
        }
        let schema = name.schema.as_deref().unwrap_or_default();
        let found = match v.or_replace {
            true => {
                self.find_and_lock(txn, &name, path, LockMode::Update)
                    .await?
            }
            false => None,
        };
        let mut defaults = Vec::new();
        let id = match found {
            Some(r) if r.kind() != Kind::View => {
                let e = format!("\"{}\" is not a view", name.name);
                return Err(error(SqlState::WRONG_OBJECT_TYPE, e));
            }
            Some(r) => {
                let old = self.view(txn, r.id).await?;
                check_columns(&old.columns, columns)?;
                // They are added one after another.
                let mut added = (old.columns.len()..columns.len()).map(|at| &columns[..=at]);
                if let Some(c) = added.find_map(|to| {
                    let (c, before) = to.split_last()?;
                    before.iter().any(|b| b.name == c.name).then_some(&c.name)
                }) {
                    let name = &name.name;
                    let e = format!("column \"{c}\" of relation \"{name}\" already exists");
                    return Err(error(SqlState::DUPLICATE_COLUMN, e));
                }
                self.forget_view(txn, &old).await?;
                defaults.extend(old.columns.iter().map(|c| c.default.clone()));
                r.id
            }
            None => {
                let mut rest = (0..columns.len()).map(|at| &columns[at..]);
                if let Some(c) = rest.find_map(|from| {
                    let (c, after) = from.split_first()?;
                    after.iter().any(|a| a.name == c.name).then_some(&c.name)
                }) {
                    let e = format!("column \"{c}\" specified more than once");
                    return Err(error(SqlState::DUPLICATE_COLUMN, e));
                }
                let id = self.take_id()?;
                if !self.claim(txn, schema, &name.name, id, VIEW).await? {
                    return Err(exists(&name.name));
                }
                id
            }
        };
        // Every name of the user's own is written down with what it stands for.
        let system = |s: &&String| matches!(&***s, "pg_catalog" | "information_schema");
        let mut columns = columns.clone();
        for (c, default) in columns.iter_mut().zip(defaults) {
            c.default = default;
        }
        let view = ViewDef {
            id,
            schema: schema.to_string(),
            name: name.name.clone(),
            query: new.text.clone(),
            search_path: path.iter().filter(system).cloned().collect(),
            columns,
            stood_for: Vec::new(),
            options: new.options,
        };
        self.put_view(txn, &view)?;
        let shape = view.as_table();
        for (at, c) in shape.columns.iter().enumerate() {
            self.put_column(txn, id, at, c)?;
        }
        self.note_uses(txn, &shape, false)?;
        for (n, s) in (0..).zip(&new.query.stood_for) {
            let row = [
                id_datum(id),
                Datum::Int4(n),
                text(&s.schema),
                text(&s.name),
                id_datum(s.id),
                together(s.columns.iter().map(|c| &**c)),
            ];
            NAMES.put(txn, self.id(), &row)?;
        }
        for (of, needed) in &new.query.needs {
            let part = number(part_of(*needed)?)?;
            USES.put(txn, self.id(), &[id_datum(*of), id_datum(id), part])?;
        }
        self.bump(txn)
    }

    /// Writes the row of `v`.
    pub(crate) fn put_view(&self, txn: &Txn, v: &ViewDef) -> Result<(), Error> {
        let flag = |f: Option<bool>| f.map_or(Datum::Null, Datum::Bool);
        let row = [
            id_datum(v.id),
            text(&v.schema),
            text(&v.name),
            text(&v.query),
            together(v.search_path.iter().map(|s| &**s)),
            flag(v.options.barrier),
            flag(v.options.invoker),
            v.options.check.map_or(Datum::Null, |o| text(o.name())),
        ];
        VIEWS.put(txn, self.id(), &row)
    }

    /// Removes what is written of `v` but for its name.
    async fn forget_view(&self, txn: &Txn, v: &ViewDef) -> Result<(), Error> {
        let db = self.id();
        self.note_uses(txn, &v.as_table(), true)?;
        txn.write(&VIEWS.key(db, &[id_datum(v.id)])?, None)?;
        for n in (0..).take(v.columns.len()) {
            let key = [id_datum(v.id), Datum::Int4(n)];
            txn.write(&COLUMNS.key(db, &key)?, None)?;
        }
        for n in (0..).take(v.stood_for.len()) {
            let key = [id_datum(v.id), Datum::Int4(n)];
            txn.write(&NAMES.key(db, &key)?, None)?;
        }
        let needed: BTreeSet<u32> = v.stood_for.iter().map(|s| s.id).collect();
        for of in needed {
            for row in USES.all(txn, db, At::Latest, Some(of)).await?.iter() {
                if row[1] == id_datum(v.id) {
                    txn.write(&USES.key(db, &row)?, None)?;
                }
            }
        }
        Ok(())
    }

    /// Removes a view that is locked and that nothing uses.
    pub(crate) async fn remove_view(&self, txn: &Txn, id: u32) -> Result<(), Error> {
        let v = self.view(txn, id).await?;
        self.release(txn, &v.schema, &v.name).await?;
        self.forget_view(txn, &v).await?;
        self.forget_comments(txn, id).await?;
        self.mark(txn, id)
    }

    /// `DROP VIEW`.
    pub async fn drop_view(
        &self,
        txn: &Txn,
        d: &Drop,
        path: &[String],
        notices: &mut Vec<Notice>,
    ) -> Result<(), Error> {
        let mut gone: Vec<u32> = Vec::new();
        // A name given twice counts as two in the message.
        let mut again = Vec::new();
        for name in &d.names {
            match self
                .find_and_lock(txn, name, path, LockMode::Update)
                .await?
            {
                Some(r) if r.kind() != Kind::View => return Err(unfit(&r, name, "a view")),
                Some(r) if gone.contains(&r.id) => again.push(String::new()),
                Some(r) => gone.push(r.id),
                None => notices.push(self.missing(txn, "view", name, d.if_exists).await?),
            }
        }
        let mut of = Vec::with_capacity(gone.len());
        for id in &gone {
            of.push((*id, view_called(path, &*self.view(txn, *id).await?)));
        }
        let uses = self.uses_of(txn, &of, &gone, path).await?;
        let dropped: Vec<String> = of.into_iter().map(|(_, name)| name).chain(again).collect();
        self.let_go(txn, d.cascade, &dropped, &uses, notices)
            .await?;
        for id in &gone {
            self.remove_view(txn, *id).await?;
        }
        if !gone.is_empty() {
            self.bump(txn)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_put_together_and_taken_apart() {
        for all in [
            vec![],
            vec![""],
            vec!["", ""],
            vec!["a", "1:b", "", "é:", "12"],
        ] {
            let Datum::Text(one) = together(all.iter().copied()) else {
                panic!("a text");
            };
            assert_eq!(apart(&one).unwrap(), all);
        }
        for bad in ["a", "2:a", "1:é", ":", "-1:a", "1:ab"] {
            assert!(apart(bad).is_err(), "{bad}");
        }
    }
}
