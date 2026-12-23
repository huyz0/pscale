//! A session that runs definitions, and inserts as a statement does.

#![allow(dead_code)]

#[path = "../../../store/tests/common/mod.rs"]
pub mod common;

use std::sync::Arc;

use common::{Disk, begin, open};
use pscale_catalog::{Database, Directory, Error, Notice, Snapshot, TxnCatalog, entry, key};
use pscale_exec::row;
use pscale_exec::scalar::Style;
use pscale_exec::types::Datum;
use pscale_sql::parse::parse;
use pscale_sql::utility::{Utility, utility};
use pscale_store::{Chunk, Store, Txn};
use pscale_txn::{Isolation, LockMode};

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
}

impl Session {
    pub fn new(db: &Arc<Database>, iso: Isolation) -> Self {
        Session {
            db: Arc::clone(db),
            txn: begin(db.store(), iso),
            catalog: TxnCatalog::default(),
            iso,
            reads: (Style::default(), Some(0)),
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
                    .create_table(t, &c, &p, (&self.reads.0, self.reads.1))
                    .await?;
                n.into_iter().collect()
            }
            Utility::CreateIndex(c) => {
                let n = db.create_index(t, &c, &p, <&Style>::default()).await?;
                n.into_iter().collect()
            }
            Utility::DropTable(d) => {
                let mut all = Vec::new();
                db.drop_table(t, &d, &p, &mut all).await?;
                all
            }
            other => panic!("{other:?}"),
        })
    }

    pub async fn catalog(&mut self) -> Arc<Snapshot> {
        self.txn.statement().unwrap();
        let view = self.txn.view().unwrap();
        let one = self.iso != ReadCommitted;
        self.catalog
            .at(&self.db, &self.txn, view, one)
            .await
            .unwrap()
    }

    /// Inserts a row as a statement does: the table's lock, the row, every index.
    pub async fn insert(&mut self, table: &str, values: &[Datum]) {
        let id = self.catalog().await.find("public", table).unwrap().def.id;
        self.db
            .lock_table(&self.txn, id, LockMode::Share)
            .await
            .unwrap();
        let c = self.catalog().await;
        let t = c.by_id(id).unwrap();
        let (mut own, mut k, mut v) = (vec![], vec![], vec![]);
        entry::row_key(&mut own, self.db.id(), &t.rows, values).unwrap();
        row::encode(values, &t.rows.columns, &mut v).unwrap();
        self.txn.insert_unique(&own, &v).await.unwrap();
        for i in &t.indexes {
            entry::index_entry(&mut k, &mut v, self.db.id(), &t.rows, i, values, &own).unwrap();
            self.txn.write(&k, Some(&v)).unwrap();
        }
    }

    pub async fn commit(self) {
        self.txn.commit().await.unwrap();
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

/// The rows an index leads to, as keys, in its order.
pub async fn through(s: &Session, table: u32, index: u32) -> Vec<Vec<u8>> {
    let mut prefix = Vec::new();
    key::begin(&mut prefix, s.db.id(), table, index);
    let (start, end) = key::all(&prefix);
    let view = s.txn.view().unwrap();
    let (mut c, mut out) = (Chunk::new(), Vec::new());
    let ends = (start.as_ref().map(|v| &**v), end.as_ref().map(|v| &**v));
    s.txn.scan(view, ends.0, ends.1, &mut c).await.unwrap();
    for i in 0..c.len() {
        let mut k = Vec::new();
        entry::row_of_entry(&mut k, c.row(i).0, c.row(i).1).unwrap();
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
