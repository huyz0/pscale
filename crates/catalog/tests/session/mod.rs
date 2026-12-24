//! A session that runs definitions, and inserts as a statement does.

#![allow(dead_code)]

#[path = "../../../store/tests/common/mod.rs"]
pub mod common;

use std::sync::Arc;

use common::{Disk, begin, open};
use pscale_catalog::{
    Database, Directory, Error, Notice, OwnNumbers, Snapshot, TxnCatalog, entry, key,
};
use pscale_exec::row;
use pscale_exec::scalar::Style;
use pscale_exec::types::Datum;
use pscale_sql::parse::parse;
use pscale_sql::utility::{Utility, utility};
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
}

impl Session {
    pub fn new(db: &Arc<Database>, iso: Isolation) -> Self {
        Session {
            db: Arc::clone(db),
            txn: begin(db.store(), iso),
            catalog: TxnCatalog::default(),
            iso,
            reads: (Style::default(), Some(0)),
            own: OwnNumbers::default(),
        }
    }

    pub async fn ddl(&mut self, sql: &str) -> Result<Vec<Notice>, Error> {
        let stmts = parse(sql, true)?;
        self.txn.statement()?;
        self.catalog.changed();
        let (db, t, p) = (&self.db, &self.txn, path());
        Ok(match utility(&stmts[0], sql)?.expect(sql) {
            Utility::CreateTable(c) => {
                let n = db
                    .create_table(t, &c, &p, (&self.reads.0, self.reads.1), &self.own)
                    .await?;
                n.into_iter().collect()
            }
            Utility::CreateIndex(c) => {
                let n = db.create_index(t, &c, &p, <&Style>::default()).await?;
                n.into_iter().collect()
            }
            Utility::DropTable(d) => {
                let mut all = Vec::new();
                db.drop_table(t, &d, &p, &self.own, &mut all).await?;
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
            Utility::DropIndex(d) => {
                let mut all = Vec::new();
                db.drop_index(t, &d, &p, &mut all).await?;
                all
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
        let at = self.txn.at(group).await?;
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
    at.scan(view, ends.0, ends.1, &mut c).await.unwrap();
    for i in 0..c.len() {
        let mut k = Vec::new();
        match index {
            0 => k.extend_from_slice(c.row(i).0),
            _ => entry::row_of_entry(&mut k, c.row(i).0, c.row(i).1).unwrap(),
        }
        out.push(k);
    }
    out
}

pub fn code(r: Result<Vec<Notice>, Error>) -> (String, String) {
    match r.expect_err("fails") {
        Error::Sql(e) => (e.code.to_string(), e.message),
        Error::Violation(v) => (v.error.code.to_string(), v.error.message),
        Error::Store(e) => (e.sqlstate().into(), e.to_string()),
    }
}
