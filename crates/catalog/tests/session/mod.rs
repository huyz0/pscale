//! A session that runs definitions, and inserts as a statement does.

#![allow(dead_code)]

#[path = "../../../store/tests/common/mod.rs"]
pub mod common;

use std::collections::BTreeSet;
use std::ops::Bound;
use std::sync::Arc;

use common::{Disk, begin, open};
use pscale_catalog::{
    Database, Directory, Error, Notice, OwnNumbers, Snapshot, Table, TxnCatalog, entry, key,
};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::row;
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::Env;
use pscale_exec::types::Datum;
use pscale_sql::parse::parse;
use pscale_sql::utility::{SchemaChange, Utility, utility};
use pscale_store::{Chunk, Store, Txn};
use pscale_txn::{Isolation, LockMode, TxnError};

use Isolation::ReadCommitted;

pub fn path() -> Vec<String> {
    vec!["public".into()]
}

/// A session with one open transaction.
pub struct Session {
    pub db: Arc<Database>,
    pub txn: Txn,
    pub catalog: TxnCatalog,
    pub iso: Isolation,
    /// The `DateStyle` and time defaults are read under.
    pub reads: (Style, Option<i64>),
    /// How far the sequences are that it made or changed.
    pub own: OwnNumbers,
    /// What the names in definitions were looked up in, where that is not the newest catalog.
    pub seen: Option<Arc<Snapshot>>,
}

impl Session {
    pub fn new(db: &Arc<Database>, iso: Isolation) -> Self {
        Session::over(db, begin(db.store(), iso), iso)
    }

    pub fn over(db: &Arc<Database>, txn: Txn, iso: Isolation) -> Self {
        Session {
            db: Arc::clone(db),
            txn,
            catalog: TxnCatalog::default(),
            iso,
            reads: (Style::default(), Some(0)),
            own: OwnNumbers::default(),
            seen: None,
        }
    }

    pub async fn ddl(&mut self, sql: &str) -> Result<Vec<Notice>, Error> {
        let stmts = parse(sql, true)?;
        let command = utility(&stmts[0], sql)?.expect(sql);
        let seen = match command {
            Utility::CreateView(_) | Utility::CreateAs(_) => Some(self.try_catalog().await?),
            _ => None,
        };
        self.txn.statement()?;
        self.catalog.changed();
        let (db, t, p) = (&self.db, &self.txn, path());
        Ok(match command {
            Utility::CreateTable(c) => {
                let reads = (&self.reads.0, self.reads.1);
                let seen = self.seen.as_deref();
                let n = Box::pin(db.create_table(t, &c, &p, reads, &self.own, seen)).await?;
                n.into_iter().collect()
            }
            Utility::CreateIndex(c) => {
                let by = pscale_catalog::Building {
                    memory: &MemoryBudget::new(1 << 20),
                    style: <&Style>::default(),
                };
                let n = Box::pin(db.create_index(t, &c, &p, by)).await?;
                n.into_iter().collect()
            }
            Utility::DropTable(d) => {
                let mut all = Vec::new();
                db.drop_table(t, &d, &p, &self.own, &mut all).await?;
                all
            }
            Utility::Truncate(c) => {
                let mut all = Vec::new();
                db.truncate(t, &c, &p, &self.own, &|_| false, &mut all)
                    .await?;
                all
            }
            Utility::CreateSequence(c) => {
                let n = db.create_sequence(t, &c, &p, &self.own).await?;
                n.into_iter().collect()
            }
            Utility::AlterSequence(a) => {
                let n = db.alter_sequence(t, &a, &p, &self.own).await?;
                n.into_iter().collect()
            }
            Utility::DropSequence(d) => {
                let mut all = Vec::new();
                db.drop_sequence(t, &d, &p, &self.own, &mut all).await?;
                all
            }
            Utility::CreateSchema(c) => {
                let name = c.name.as_deref().expect("a name");
                let n = db.create_schema(t, name, 10, c.if_not_exists).await?;
                n.into_iter().collect()
            }
            Utility::DropSchema(d) => {
                let mut all = Vec::new();
                db.drop_schemas(t, &d, &p, &self.own, &mut all).await?;
                all
            }
            Utility::AlterSchema(a) => {
                match a.change {
                    SchemaChange::Name(to) => db.rename_schema(t, &a.name, &to).await?,
                    SchemaChange::Owner(_) => db.give_schema(t, &a.name, 3373).await?,
                }
                Vec::new()
            }
            Utility::SetSchema(s) => db.set_schema(t, &s, &p).await?.into_iter().collect(),
            Utility::DropIndex(d) => {
                let mut all = Vec::new();
                db.drop_index(t, &d, &p, &mut all).await?;
                all
            }
            Utility::CreateView(v) => {
                let settings = pscale_sql::Settings {
                    search_path: p.clone(),
                    ..Default::default()
                };
                let seen = seen.expect("the catalog that a view is read by");
                let new = v.read(&*seen, &settings, &Env::default())?;
                db.hold_needed(t, &new.query, &seen).await?;
                db.create_view(t, &v, &new, &p).await?;
                Vec::new()
            }
            Utility::DropView(d) => {
                let mut all = Vec::new();
                db.drop_view(t, &d, false, &p, &mut all).await?;
                all
            }
            // Its rows are the server's to write.
            Utility::CreateAs(c) => {
                let settings = pscale_sql::Settings {
                    search_path: p.clone(),
                    ..Default::default()
                };
                let seen = seen.expect("the catalog that a query is read by");
                let new = c.read(&*seen, &settings, &[], &Env::default())?;
                db.hold_needed(t, &new.query, &seen).await?;
                let made = db.create_filled(t, &c, &new, &p).await?;
                made.err().into_iter().collect()
            }
            Utility::Refresh(r) => {
                db.empty_to_refresh(t, &r, &p).await?;
                Vec::new()
            }
            Utility::DropMaterialized(d) => {
                let mut all = Vec::new();
                db.drop_view(t, &d, true, &p, &mut all).await?;
                all
            }
            Utility::AlterTable(a) => {
                let by = pscale_catalog::Asker {
                    path: &p,
                    style: &self.reads.0,
                    memory: &MemoryBudget::new(1 << 20),
                    now: self.reads.1,
                    user: "me",
                    own: &self.own,
                    seen: self.seen.as_deref(),
                    // Every default is an `int` of seven.
                    value: &|_| {
                        Ok(pscale_catalog::Fill::Same(
                            [&[1, 0, 0][..], &[7, 0, 0, 0]].concat().into(),
                        ))
                    },
                };
                let mut all = Vec::new();
                Box::pin(db.alter_table(t, &a, by, &mut all)).await?;
                all
            }
            Utility::Comment(c) => {
                db.comment(t, &c.on, c.to.as_deref(), &p).await?;
                Vec::new()
            }
            Utility::Rename(r) => {
                let n = db.rename(t, &r, &p).await?;
                n.into_iter().collect()
            }
            other => panic!("{other:?}"),
        })
    }

    pub async fn catalog(&mut self) -> Arc<Snapshot> {
        self.try_catalog().await.unwrap()
    }

    pub async fn try_catalog(&mut self) -> Result<Arc<Snapshot>, Error> {
        self.txn.statement()?;
        let view = self.txn.view()?;
        let one = self.iso != ReadCommitted;
        self.catalog.at(&self.db, &self.txn, view, one).await
    }

    /// Inserts a row as a statement does: the table's lock, the row, every index.
    pub async fn insert(&mut self, table: &str, values: &[Datum]) {
        self.try_insert(table, values).await.unwrap();
    }

    pub async fn try_insert(&mut self, table: &str, values: &[Datum]) -> Result<(), Error> {
        let gone = || Error::Store(TxnError::SerializationFailure.into());
        let c = self.try_catalog().await?;
        let t = c.find("public", table).ok_or_else(gone)?;
        let (id, group) = (t.def.id, t.group);
        self.db
            .lock_table(&self.txn, (id, group), LockMode::Share)
            .await?;
        let c = self.try_catalog().await?;
        // Dropped while it waited.
        let t = c.by_id(id).ok_or_else(gone)?;
        self.put(t, values).await
    }

    /// The row and its entries in every index that `t` has, whose lock it has.
    pub async fn put(&self, t: &Table, values: &[Datum]) -> Result<(), Error> {
        let at = self.txn.at_all(t.groups(), Vec::new).await?;
        let (mut own, mut k, mut v) = (vec![], vec![], vec![]);
        entry::row_key(&mut own, self.db.id(), &t.rows, values)?;
        row::encode(values, &t.rows.columns, &mut v)?;
        at.insert_unique(&own, &v).await?;
        for i in &t.indexes {
            entry::index_entry(&mut k, &mut v, self.db.id(), &t.rows, i, values, &own)?;
            at.write(&k, Some(&v)).await?;
        }
        Ok(())
    }

    pub async fn commit(self) {
        self.db.keep_numbers(&self.txn, &self.own).await.unwrap();
        self.txn.commit().await.unwrap();
        self.own.forget(true);
    }

    /// `ROLLBACK`.
    pub fn undo(self) {
        self.own.undo(Default::default());
        self.txn.rollback();
    }
}

pub async fn fresh() -> (Store, Arc<Database>) {
    let store = open(&Disk::default());
    let dir = Directory::open(store.clone()).await.unwrap();
    let home = dir.create("d", false, |_| 1).await.unwrap();
    let db = Arc::new(Database::open(store.clone(), home.id).await.unwrap());
    (store, db)
}

/// Runs each definition in a transaction of its own.
pub async fn define(db: &Arc<Database>, all: &[&str]) {
    for sql in all {
        let mut s = Session::new(db, ReadCommitted);
        s.ddl(sql).await.expect(sql);
        s.commit().await;
    }
}

/// The rows of a table in `group` that an index leads to, or all for its own key's index 0, as
/// keys, in its order.
pub async fn through(s: &Session, table: u32, index: u32, group: u64) -> Vec<Vec<u8>> {
    let mut prefix = Vec::new();
    key::begin(&mut prefix, s.db.id(), table, index);
    let (start, end) = key::all(&prefix);
    let view = s.txn.view().unwrap();
    let (mut c, mut out) = (Chunk::new(), Vec::new());
    let ends = (start.as_ref().map(|v| &**v), end.as_ref().map(|v| &**v));
    let at = s.txn.at(group).await.unwrap();
    loop {
        at.scan(view, ends.0, ends.1, &mut c).await.unwrap();
        for i in 0..c.len() {
            let mut k = Vec::new();
            match index {
                0 => k.extend_from_slice(c.row(i).0),
                _ => entry::row_of_entry(&mut k, 0, c.row(i).0, c.row(i).1).unwrap(),
            }
            out.push(k);
        }
        if !c.more() {
            return out;
        }
    }
}

/// The numbers that a table in `group` has rows or entries under, whatever the catalog says; marks are none.
pub async fn numbers_with_rows(s: &Session, table: u32, group: u64) -> BTreeSet<u32> {
    let mut prefix = s.db.id().to_be_bytes().to_vec();
    prefix.extend(table.to_be_bytes());
    let end = [&prefix[..], &[0xff; 5]].concat();
    let (view, mut c) = (s.txn.view().unwrap(), Chunk::new());
    let at = s.txn.at(group).await.unwrap();
    let mut all = BTreeSet::new();
    loop {
        let ends = (Bound::Included(&prefix[..]), Bound::Excluded(&end[..]));
        at.scan(view, ends.0, ends.1, &mut c).await.unwrap();
        for i in 0..c.len() {
            let (key, _) = c.row(i);
            if key.len() > key::PREFIX {
                all.insert(u32::from_be_bytes(key[12..16].try_into().unwrap()));
            }
        }
        if !c.more() {
            return all;
        }
    }
}

pub fn code(r: Result<Vec<Notice>, Error>) -> (String, String) {
    match r.expect_err("fails") {
        Error::Sql(e) => (e.code.to_string(), e.message),
        Error::Violation(v) => (v.error.code.to_string(), v.error.message),
        Error::Store(e) => (e.sqlstate().into(), e.to_string()),
    }
}
