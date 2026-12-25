//! The identity columns of an `ALTER TABLE`, and the sequences that go with a column.

use pscale_sql::utility::Written;
use pscale_sql::{SequenceDef, SqlError, SqlState, TableDef};
use pscale_store::Txn;
use pscale_txn::LockMode;

use super::{Change, column};
use crate::define::Notice;
use crate::sequence::called;
use crate::snapshot::Snapshot;
use crate::stored::{At, corrupt};
use crate::{Database, Error};

/// The error of a column that is an identity, where none may be, or the other way round.
pub(super) fn identity(code: SqlState, name: &str, table: &TableDef, is: &str) -> SqlError {
    let table = &table.name;
    let e = format!("column \"{name}\" of relation \"{table}\" {is}");
    SqlError::new(code, e)
}

impl Database {
    /// The sequences that column `at` of table `id`, which is locked, owns; they are locked too.
    async fn sequences_of(&self, txn: &Txn, id: u32, at: usize) -> Result<Vec<SequenceDef>, Error> {
        let mut locked = Vec::new();
        loop {
            let one = Snapshot::load(txn, self, At::Latest, Some(id), 0).await?;
            let its = |s: &SequenceDef| s.owner.is_some_and(|o| o.column == at);
            let all: Vec<SequenceDef> = { one.sequences() }
                .filter(|s| its(s))
                .map(|s| (**s).clone())
                .collect();
            // One may have been changed while another transaction had it.
            let before = locked.len();
            for s in &all {
                if !locked.contains(&s.id) {
                    self.lock_table(txn, (s.id, self.home()), LockMode::Update)
                        .await?;
                    locked.push(s.id);
                }
            }
            if locked.len() == before {
                return Ok(all);
            }
        }
    }
}

impl Change<'_> {
    /// `ATExecAddIdentity`, after the sequence that comes with it.
    pub(super) async fn add_identity(
        &mut self,
        def: &TableDef,
        name: &str,
        always: bool,
        options: &Written,
    ) -> Result<(), Error> {
        let (db, txn, own) = (self.db, self.txn, self.by.own);
        let at = column(def, name)?;
        let c = &def.columns[at];
        let new = self.of.new_sequence(options, (at, c.ty.oid, always))?;
        let place = (&*def.schema, &*def.name, name);
        let (mut s, state) = db.sequence_of(txn, &new, place, self.by.path).await?;
        let not_ready = |is| {
            let code = SqlState::OBJECT_NOT_IN_PREREQUISITE_STATE;
            Err(identity(code, name, def, is).into())
        };
        if !c.not_null {
            return not_ready("must be declared NOT NULL before identity can be added");
        }
        if c.identity.is_some() {
            return not_ready("is already an identity column");
        }
        if c.default.is_some() {
            return not_ready("already has a default value");
        }
        db.begin_state(txn, &mut s, state, own)?;
        s.owner.get_or_insert_default().table = self.id;
        db.put_sequence(txn, &s, None)
    }

    /// The sequence of identity column `name`, or that it is none.
    pub(super) async fn identity_of(
        &self,
        def: &TableDef,
        at: usize,
    ) -> Result<Option<SequenceDef>, Error> {
        let Some(i) = def.columns[at].identity else {
            return Ok(None);
        };
        let all = self.db.sequences_of(self.txn, self.id, at).await?;
        let s = all.into_iter().find(|s| s.id == i.sequence);
        s.ok_or_else(corrupt).map(Some)
    }

    /// `ATExecSetIdentity`, after the `ALTER SEQUENCE` that its options make.
    pub(super) async fn set_identity(
        &mut self,
        def: &TableDef,
        name: &str,
        always: Option<bool>,
        options: &Written,
    ) -> Result<(), Error> {
        let at = column(def, name)?;
        let Some(mut s) = self.identity_of(def, at).await? else {
            let code = SqlState::OBJECT_NOT_IN_PREREQUISITE_STATE;
            return Err(identity(code, name, def, "is not an identity column").into());
        };
        let options = self.of.sequence_options(options);
        if let (Some(o), Some(_)) = (&mut s.owner, always) {
            o.identity = always;
        }
        let (path, own) = (self.by.path, self.by.own);
        self.db
            .change_sequence(self.txn, &mut s, &options, path, own)
            .await
    }

    /// `ATExecDropIdentity`.
    pub(super) async fn drop_identity(
        &mut self,
        def: &TableDef,
        name: &str,
        if_exists: bool,
    ) -> Result<(), Error> {
        let at = column(def, name)?;
        if def.columns[at].identity.is_none() {
            let code = SqlState::OBJECT_NOT_IN_PREREQUISITE_STATE;
            let e = identity(code, name, def, "is not an identity column");
            if if_exists {
                let e = format!("{}, skipping", e.message);
                self.notices.push(Notice::plain(e));
                return Ok(());
            }
            return Err(e.into());
        }
        self.drop_sequences(at, false, None, Vec::new()).await
    }

    /// Drops the sequences of column `at`; what uses them, or one of the `others` that go with it,
    /// is told that `dropped` goes, or they do.
    pub(super) async fn drop_sequences(
        &mut self,
        at: usize,
        cascade: bool,
        dropped: Option<Vec<String>>,
        others: Vec<(u32, String)>,
    ) -> Result<(), Error> {
        let (db, txn, path) = (self.db, self.txn, self.by.path);
        let all = db.sequences_of(txn, self.id, at).await?;
        let of = all.iter().map(|s| (s.id, called(s, path)));
        let of: Vec<_> = others.into_iter().chain(of).collect();
        let uses = db.uses_of(txn, &of, &[], path).await?;
        let dropped = match dropped {
            Some(d) => d,
            None => of.into_iter().map(|(_, name)| name).collect(),
        };
        db.let_go(txn, cascade, &dropped, &uses, self.notices)
            .await?;
        for s in &all {
            db.remove_sequence(txn, s, self.by.own).await?;
        }
        Ok(())
    }
}
