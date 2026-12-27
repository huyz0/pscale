//! `CREATE SEQUENCE`, `ALTER SEQUENCE` and `DROP SEQUENCE`.

use pscale_exec::types::Datum;
use pscale_sql::utility::{
    AlterSequence, CreateSequence, Drop, NewSequence, OwnedBy, SequenceOptions, TableName,
};
use pscale_sql::{SequenceDef, SequenceOwner, SequenceParams, SequenceState, SqlError, SqlState};
use pscale_store::Txn;
use pscale_txn::LockMode;

use crate::define::{Notice, error, exists, skipped_existing};
use crate::depend::shown;
use crate::names::candidate;
use crate::numbers::OwnNumbers;
use crate::relations::{Kind, Relation};
use crate::remove::{skipped, unfit};
use crate::schema::undefined_in;
use crate::snapshot::Snapshot;
use crate::stored::{Cursor, SEQUENCES, corrupt, id_datum, text};
use crate::{Database, Error};

/// The sequence that a row of [`SEQUENCES`] is.
pub(crate) fn read_sequence(row: Vec<Datum>) -> Result<SequenceDef, Error> {
    let mut c = Cursor::new(row);
    let table = c.id()?;
    let (id, schema, name) = (c.id()?, c.text()?, c.text()?);
    let column = usize::try_from(c.int()?).map_err(|_| corrupt())?;
    let identity = match &*c.text()? {
        "a" => Some(true),
        "d" => Some(false),
        "n" => None,
        _ => return Err(corrupt()),
    };
    Ok(SequenceDef {
        id,
        schema,
        name,
        params: SequenceParams {
            ty: c.id()?,
            start: c.signed()?,
            increment: c.signed()?,
            min: c.signed()?,
            max: c.signed()?,
            cache: c.signed()?,
            cycle: c.flag()?,
        },
        owner: (table != 0).then_some(SequenceOwner {
            table,
            column,
            identity,
        }),
        storage: c.id()?,
    })
}

fn sequence_row(s: &SequenceDef) -> [Datum; 14] {
    let (table, column) = s.owner.map_or((0, 0), |o| (o.table, o.column));
    let identity = match s.owner.and_then(|o| o.identity) {
        Some(true) => "a",
        Some(false) => "d",
        None => "n",
    };
    let p = &s.params;
    [
        id_datum(table),
        id_datum(s.id),
        text(&s.schema),
        text(&s.name),
        Datum::Int4(i32::try_from(column).unwrap_or(-1)),
        text(identity),
        id_datum(p.ty),
        Datum::Int8(p.start),
        Datum::Int8(p.increment),
        Datum::Int8(p.min),
        Datum::Int8(p.max),
        Datum::Int8(p.cache),
        Datum::Bool(p.cycle),
        id_datum(s.storage),
    ]
}

/// How messages call a sequence.
pub(crate) fn called(s: &SequenceDef, path: &[String]) -> String {
    format!("sequence {}", shown(path, &s.schema, &s.name))
}

/// The default of a `serial` column whose sequence is `id`.
pub(crate) fn default_text(id: u32) -> String {
    format!("nextval('{id}'::regclass)")
}

impl Database {
    /// The sequence for a new column (`generateSerialExtraStmts`), with its name taken, and where
    /// it begins.
    pub(crate) async fn sequence_of(
        &self,
        txn: &Txn,
        new: &NewSequence,
        (schema, table, column): (&str, &str, &str),
        path: &[String],
    ) -> Result<(SequenceDef, SequenceState), Error> {
        let id = self.take_id(txn)?;
        let of = TableName {
            schema: Some(schema.to_string()),
            name: table.to_string(),
            only: false,
            position: None,
        };
        let schema = match &new.name {
            Some(n) if n.schema.is_some() => self.creation_schema(txn, n, path).await?,
            _ => schema.to_string(),
        };
        let name = new.name.as_ref().map(|n| &*n.name);
        let made = new.options.read(None)?;
        let name = match name {
            Some(n) if self.claim(txn, &schema, n, id, 0).await? => n.to_string(),
            Some(n) => return Err(exists(n)),
            None => {
                let mut pass = 0;
                loop {
                    let n = candidate(table, &[column], "seq", pass);
                    if self.claim(txn, &schema, &n, id, 0).await? {
                        break n;
                    }
                    pass += 1;
                }
            }
        };
        if of.schema.as_ref() != Some(&schema) {
            return Err(self.apart(txn, &schema, of).await);
        }
        let s = SequenceDef {
            id,
            schema,
            name,
            params: made.params,
            owner: Some(SequenceOwner {
                table: 0,
                column: new.column,
                identity: new.always,
            }),
            storage: 0,
        };
        Ok((s, made.state.ok_or_else(corrupt)?))
    }

    /// The error for a column of `table` whose sequence would be in `schema`, another one: Postgres
    /// looks for the table there.
    async fn apart(&self, txn: &Txn, schema: &str, table: TableName) -> Error {
        let there = TableName {
            schema: Some(schema.to_string()),
            ..table
        };
        match self.find(txn, &there, &[]).await {
            Ok(None) => undefined_in("relation", &there, true),
            Ok(Some(_)) => SqlError::unsupported("a sequence outside its table's schema").into(),
            Err(e) => e,
        }
    }

    /// Writes a sequence that is new or locked; `was` is whose it was.
    pub(crate) fn put_sequence(
        &self,
        txn: &Txn,
        s: &SequenceDef,
        was: Option<SequenceOwner>,
    ) -> Result<(), Error> {
        if was.map(|o| o.table) != s.owner.map(|o| o.table) {
            self.delete_sequence(txn, s.id, was)?;
        }
        SEQUENCES.put(txn, self.id(), &sequence_row(s))
    }

    pub(crate) fn delete_sequence(
        &self,
        txn: &Txn,
        id: u32,
        owner: Option<SequenceOwner>,
    ) -> Result<(), Error> {
        let table = owner.map_or(0, |o| o.table);
        let key = SEQUENCES.key(self.id(), &[id_datum(table), id_datum(id)])?;
        Ok(txn.write(&key, None)?)
    }

    /// Gives `s` a state of its own, which nobody else sees before the commit.
    pub(crate) fn begin_state(
        &self,
        txn: &Txn,
        s: &mut SequenceDef,
        state: SequenceState,
        own: &OwnNumbers,
    ) -> Result<(), Error> {
        let is_new = s.storage == 0;
        // The first has the number of the sequence, and a later one is none that a database without this change
        // would have given to something.
        s.storage = match is_new {
            true => s.id,
            false => self.take_number(txn)?,
        };
        self.put_state(txn, s.storage, state)?;
        own.begin(s.storage, state, is_new.then_some(s.id));
        Ok(())
    }

    /// `CREATE SEQUENCE`.
    pub async fn create_sequence(
        &self,
        txn: &Txn,
        c: &CreateSequence,
        path: &[String],
        own: &OwnNumbers,
    ) -> Result<Option<Notice>, Error> {
        let schema = self.creation_schema(txn, &c.name, path).await?;
        let (id, name) = (self.take_id(txn)?, &*c.name.name);
        let free = self.claim(txn, &schema, name, id, 0).await?;
        if !free && c.if_not_exists {
            self.give_back(txn, id);
            return Ok(Some(skipped_existing(name)));
        }
        self.have_schemas(txn, c.options.type_schema()).await?;
        let new = c.options.read(None)?;
        if !free {
            return Err(exists(name));
        }
        let mut s = SequenceDef {
            id,
            schema,
            name: name.into(),
            params: new.params,
            owner: None,
            storage: 0,
        };
        let state = new.state.ok_or_else(corrupt)?;
        self.begin_state(txn, &mut s, state, own)?;
        if let Some(by) = &new.owner {
            s.owner = self.owner(txn, &s, by, path).await?;
        }
        self.put_sequence(txn, &s, None)?;
        self.bump(txn).await?;
        Ok(None)
    }

    /// `ALTER SEQUENCE` with options.
    pub async fn alter_sequence(
        &self,
        txn: &Txn,
        a: &AlterSequence,
        path: &[String],
        own: &OwnNumbers,
    ) -> Result<Option<Notice>, Error> {
        let mut s = match self.lock_sequence(txn, &a.name, path).await? {
            Some(Ok(s)) => s,
            Some(Err(other)) => {
                let e = format!("cannot open relation \"{}\"", a.name.name);
                return Err(SqlError::new(SqlState::WRONG_OBJECT_TYPE, e)
                    .with_detail(other.kind().unfit())
                    .into());
            }
            None if a.if_exists => return Ok(Some(skipped(&a.name))),
            None => return Err(self.undefined(txn, "relation", &a.name).await),
        };
        self.change_sequence(txn, &mut s, &a.options, path, own)
            .await?;
        self.bump(txn).await?;
        Ok(None)
    }

    /// Gives `s`, which is locked, other options, and writes it.
    pub(crate) async fn change_sequence(
        &self,
        txn: &Txn,
        s: &mut SequenceDef,
        options: &SequenceOptions,
        path: &[String],
        own: &OwnNumbers,
    ) -> Result<(), Error> {
        let was = s.owner;
        // What only gives it another owner lets others take numbers.
        let at = match options.count() {
            true => self.halt(txn, s, own).await?,
            false => SequenceState {
                last: s.params.start,
                called: false,
            },
        };
        self.have_schemas(txn, options.type_schema()).await?;
        let new = options.read(Some((s.params, at)))?;
        if let Some(state) = new.state {
            self.drop_state(txn, s)?;
            s.params = new.params;
            self.begin_state(txn, s, state, own)?;
        }
        if let Some(by) = &new.owner {
            s.owner = self.owner(txn, s, by, path).await?;
        }
        self.put_sequence(txn, s, was)
    }

    /// `ResetSequence`: `s`, which is locked, begins again.
    pub(crate) async fn restart(
        &self,
        txn: &Txn,
        mut s: SequenceDef,
        own: &OwnNumbers,
    ) -> Result<(), Error> {
        self.halt(txn, &s, own).await?;
        self.drop_state(txn, &s)?;
        let state = SequenceState {
            last: s.params.start,
            called: false,
        };
        self.begin_state(txn, &mut s, state, own)?;
        self.put_sequence(txn, &s, s.owner)
    }

    /// Finds a sequence by name, locks it and reads it; or finds what is of another kind.
    async fn lock_sequence(
        &self,
        txn: &Txn,
        name: &TableName,
        path: &[String],
    ) -> Result<Option<Result<SequenceDef, Relation>>, Error> {
        let found = self
            .find_and_lock(txn, name, path, LockMode::Update)
            .await?;
        let Some(found) = found else {
            return Ok(None);
        };
        if found.kind() != Kind::Sequence {
            return Ok(Some(Err(found)));
        }
        let known = Snapshot::newest(txn, self).await?;
        let s = known.sequence_by_id(found.id).ok_or_else(corrupt)?;
        Ok(Some(Ok((**s).clone())))
    }

    /// `process_owned_by`: whose `s` is from now on.
    async fn owner(
        &self,
        txn: &Txn,
        s: &SequenceDef,
        by: &OwnedBy,
        path: &[String],
    ) -> Result<Option<SequenceOwner>, Error> {
        let not_ready = |e: &str| SqlError::new(SqlState::OBJECT_NOT_IN_PREREQUISITE_STATE, e);
        let new = match by {
            OwnedBy::None => None,
            OwnedBy::Column(table, column) => {
                let found = self
                    .find_and_lock(txn, table, path, LockMode::Share)
                    .await?;
                let Some(found) = found else {
                    return Err(self.undefined(txn, "relation", table).await);
                };
                if !found.is_table() {
                    let e = format!("sequence cannot be owned by relation \"{}\"", table.name);
                    return Err(SqlError::new(SqlState::WRONG_OBJECT_TYPE, e)
                        .with_detail(found.kind().unfit())
                        .into());
                }
                if found.schema != s.schema {
                    let e = "sequence must be in same schema as table it is linked to";
                    return Err(not_ready(e).into());
                }
                let def = self.table(txn, found.id).await?.def;
                let is = |c: &pscale_sql::ColumnDef| !c.is_hidden() && *c.name == **column;
                let column = def.columns.iter().position(is).ok_or_else(|| {
                    let e = format!(
                        "column \"{column}\" of relation \"{}\" does not exist",
                        table.name
                    );
                    error(SqlState::UNDEFINED_COLUMN, e)
                })?;
                Some(SequenceOwner {
                    table: found.id,
                    column,
                    identity: None,
                })
            }
        };
        if let Some(o) = s.owner.filter(|o| o.identity.is_some()) {
            let table = self.table(txn, o.table).await?;
            let e = "cannot change ownership of identity sequence";
            let to = &table.def.name;
            return Err(SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e)
                .with_detail(format!(
                    "Sequence \"{}\" is linked to table \"{to}\".",
                    s.name
                ))
                .into());
        }
        Ok(new)
    }

    /// `DROP SEQUENCE`.
    pub async fn drop_sequence(
        &self,
        txn: &Txn,
        d: &Drop,
        path: &[String],
        own: &OwnNumbers,
        notices: &mut Vec<Notice>,
    ) -> Result<(), Error> {
        let mut drop: Vec<SequenceDef> = Vec::new();
        // A name given twice counts as two in the message.
        let mut again = Vec::new();
        for name in &d.names {
            match self.lock_sequence(txn, name, path).await? {
                Some(Err(other)) => return Err(unfit(&other, name, "a sequence")),
                Some(Ok(s)) if drop.iter().any(|d| d.id == s.id) => again.push(String::new()),
                Some(Ok(s)) => drop.push(s),
                None => notices.push(self.missing(txn, "sequence", name, d.if_exists).await?),
            }
        }
        for s in &drop {
            if let Some(o) = s.owner.filter(|o| o.identity.is_some()) {
                return Err(self.needed(txn, s, o, path).await?);
            }
        }
        let of: Vec<_> = drop.iter().map(|s| (s.id, called(s, path))).collect();
        let uses = self.uses_of(txn, &of, &[], path).await?;
        let dropped: Vec<String> = of.into_iter().map(|(_, name)| name).chain(again).collect();
        self.let_go(txn, d.cascade, &dropped, &uses, notices)
            .await?;
        for s in &drop {
            self.remove_sequence(txn, s, own).await?;
        }
        if !drop.is_empty() {
            self.bump(txn).await?;
        }
        Ok(())
    }

    /// Removes a sequence that is locked, or whose table is, and that nothing uses.
    pub(crate) async fn remove_sequence(
        &self,
        txn: &Txn,
        s: &SequenceDef,
        own: &OwnNumbers,
    ) -> Result<(), Error> {
        self.halt(txn, s, own).await?;
        self.drop_state(txn, s)?;
        self.release(txn, &s.schema, &s.name).await?;
        self.forget_comments(txn, s.id).await?;
        self.delete_sequence(txn, s.id, s.owner)?;
        self.mark(txn, s.id)
    }
}
