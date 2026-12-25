//! `ALTER TABLE`: the changes that leave the rows as they are stored. What they have to pass from now
//! on is told to the caller, which has the executor to test them with.

mod add;
mod drop;
mod foreign;
mod identity;
mod key;
mod rename;
mod retype;
mod rewrite;

use std::sync::Arc;

use pscale_exec::scalar::Style;
use pscale_sql::utility::{Action, AlterTable, Kind as Called, Pass, TableName, is_system_column};
use pscale_sql::{CheckDef, ColumnDef, SqlError, SqlState, TableDef, ViewOptions};
use pscale_store::Txn;
use pscale_txn::LockMode;

pub use self::add::{Fill, Filled};
use self::identity::identity;
pub(crate) use self::key::row_id;
use self::retype::Types;
pub use self::rewrite::{Cast, Rewritten};
use crate::define::{Notice, error, undefined};
use crate::names::candidate;
use crate::numbers::OwnNumbers;
use crate::relations::{Kind, Relation};
use crate::remove::skipped;
use crate::snapshot::{Snapshot, Table};
use crate::stored::{CHECKS, corrupt, id_datum};
use crate::{Database, Error};

/// For whom a definition is changed.
#[derive(Clone, Copy)]
pub struct Asker<'a> {
    /// The search path.
    pub path: &'a [String],
    /// What expressions are read under.
    pub style: &'a Style,
    /// The transaction's start, likewise.
    pub now: Option<i64>,
    /// The role, the only one there is to them.
    pub user: &'a str,
    /// The transaction's own sequences.
    pub own: &'a OwnNumbers,
    /// The catalog that the names in expressions are looked up in.
    pub seen: Option<&'a Snapshot>,
    /// What a new column's default gives the rows that are there.
    pub value: &'a (dyn Fn(&ColumnDef) -> Result<Fill, Error> + Sync),
}

/// What is to be done to the rows of a table after an `ALTER TABLE`: in this order.
#[derive(Clone, Debug, Default)]
pub struct Altered {
    /// The table.
    pub table: u32,
    /// Whether they are all written anew, and how.
    pub rewritten: Option<Rewritten>,
    /// The columns that each row is given a value of.
    pub filled: Vec<Filled>,
    /// The columns that may have no null from now on, by ordinal.
    pub not_null: Vec<usize>,
    /// The new checks by id, in the order in which they were added.
    pub checks: Vec<u32>,
    /// The foreign keys, each by its table and id, whose rows are to be tested.
    pub foreign: Vec<(u32, u32)>,
    /// The new indexes by id whose entries are made only once the rows are written.
    pub indexes: Vec<u32>,
}

/// An `ALTER TABLE` on its way.
struct Change<'a> {
    db: &'a Database,
    txn: &'a Txn,
    /// The command.
    of: &'a AlterTable,
    by: Asker<'a>,
    /// The table, which is locked.
    id: u32,
    /// As the statement finds it.
    found: Option<Arc<Table>>,
    types: Types,
    notices: &'a mut Vec<Notice>,
    out: Altered,
    /// The constraints of new columns, which are still to be made.
    made: Vec<(Pass, Action)>,
}

/// The error of a column that is not there.
fn no_column(name: &str, table: &TableDef) -> Error {
    let e = format!(
        "column \"{name}\" of relation \"{}\" does not exist",
        table.name
    );
    error(SqlState::UNDEFINED_COLUMN, e)
}

/// The column of `table` that is called `name`; `what` cannot be done to a system column.
fn find_column(table: &TableDef, name: &str, what: &str) -> Result<Option<usize>, Error> {
    if is_system_column(name) {
        let e = format!("cannot {what} system column \"{name}\"");
        return Err(error(SqlState::FEATURE_NOT_SUPPORTED, e));
    }
    let is = |c: &ColumnDef| !c.is_hidden() && *c.name == *name;
    Ok(table.columns.iter().position(is))
}

/// The same, which has to be there.
fn column(table: &TableDef, name: &str) -> Result<usize, Error> {
    find_column(table, name, "alter")?.ok_or_else(|| no_column(name, table))
}

fn no_constraint(name: &str, table: &TableDef) -> String {
    let table = &table.name;
    format!("constraint \"{name}\" of relation \"{table}\" does not exist")
}

/// Another constraint of the table is called `name`.
pub(crate) fn constraint_exists(name: &str, table: &TableDef) -> Error {
    let e = format!(
        "constraint \"{name}\" for relation \"{}\" already exists",
        table.name
    );
    error(SqlState::DUPLICATE_OBJECT, e)
}

impl Database {
    /// Locks the relation that `a` changes, if it is there. Names in it are to be looked up only then.
    pub async fn lock_to_alter(
        &self,
        txn: &Txn,
        a: &AlterTable,
        path: &[String],
    ) -> Result<(), Error> {
        let lock = self.find_and_lock(txn, &a.table, path, LockMode::Update);
        lock.await.map(|_| ())
    }

    /// `ALTER TABLE`: nothing to test if it only skips. `notices` are the client's even when it fails.
    pub async fn alter_table(
        &self,
        txn: &Txn,
        a: &AlterTable,
        by: Asker<'_>,
        notices: &mut Vec<Notice>,
    ) -> Result<Altered, Error> {
        let found = self
            .find_and_lock(txn, &a.table, by.path, LockMode::Update)
            .await?;
        let Some(found) = found else {
            if a.if_exists {
                notices.push(skipped(&a.table));
                return Ok(Altered::default());
            }
            return Err(undefined("relation", &a.table));
        };
        match a.of {
            Called::Sequence if found.kind() != Kind::Sequence => {
                return Err(not_a(&a.table, "a sequence"));
            }
            Called::View if found.kind() != Kind::View => return Err(not_a(&a.table, "a view")),
            _ => {}
        }
        let default = |s: &Action| matches!(s, Action::SetDefault(..) | Action::DropDefault(_));
        if found.kind() == Kind::View && a.steps.iter().all(|(_, s)| default(s)) {
            return Err(SqlError::unsupported("a default of a view's column").into());
        }
        if let Some(action) = a.of_tables.filter(|_| !found.is_table()) {
            let e = format!(
                "ALTER action {action} cannot be performed on relation \"{}\"",
                a.table.name
            );
            return Err(SqlError::new(SqlState::WRONG_OBJECT_TYPE, e)
                .with_detail(found.kind().unfit())
                .into());
        }
        let mut change = Change {
            db: self,
            txn,
            of: a,
            by,
            id: found.id,
            found: match found.is_table() {
                true => Some(Arc::new(self.table(txn, found.id).await?)),
                false => None,
            },
            types: Types::default(),
            notices,
            out: Altered::default(),
            made: Vec::new(),
        };
        change.read_types().await?;
        for (pass, step) in &a.steps {
            if *pass > Pass::Columns {
                change.after_types().await?;
            }
            change.catch_up(*pass).await?;
            change.step(step).await?;
        }
        change.after_types().await?;
        change.catch_up(Pass::Rest).await?;
        let out = change.out;
        self.changed(txn, &found).await?;
        Ok(Altered {
            table: found.id,
            ..out
        })
    }

    /// Makes what was done to the relation `of` a new version of the catalog.
    async fn changed(&self, txn: &Txn, of: &Relation) -> Result<(), Error> {
        if !matches!(of.kind(), Kind::Sequence | Kind::View) {
            self.fence(txn, (of.table, of.group)).await?;
        }
        self.bump(txn)
    }
}

/// The error that `ALTER SEQUENCE` or `ALTER VIEW` found another kind of relation.
fn not_a(name: &TableName, kind: &str) -> Error {
    let e = format!("\"{}\" is not {kind}", name.name);
    error(SqlState::WRONG_OBJECT_TYPE, e)
}

impl Change<'_> {
    /// Makes the constraints of new columns that come before the others of `pass`.
    async fn catch_up(&mut self, pass: Pass) -> Result<(), Error> {
        while let Some(next) = self.made.iter().map(|m| m.0).min().filter(|p| *p <= pass) {
            let at = self.made.iter().position(|m| m.0 == next);
            let (_, step) = self.made.remove(at.unwrap_or_default());
            self.step(&step).await?;
        }
        Ok(())
    }

    async fn step(&mut self, step: &Action) -> Result<(), Error> {
        // Of any relation; the rest is of a table.
        if let Action::Owner(to) = step {
            return self.owner(to.as_deref());
        }
        if let Action::Options { options, reset } = step {
            return self.set_options(*options, *reset).await;
        }
        let table = self.db.table(self.txn, self.id).await?;
        let def = &table.def;
        match step {
            Action::AddColumn {
                column,
                if_not_exists,
            } => self.add_column(&table, column, *if_not_exists).await,
            Action::DropColumn {
                column,
                if_exists,
                cascade,
            } => match find_column(def, column, "drop")? {
                Some(at) => self.drop_column(&table, at, *cascade).await,
                None if *if_exists => {
                    let e = format!(
                        "column \"{column}\" of relation \"{}\" does not exist, skipping",
                        def.name
                    );
                    self.notices.push(Notice::plain(e));
                    Ok(())
                }
                None => Err(no_column(column, def)),
            },
            Action::DropConstraint {
                name,
                if_exists,
                cascade,
            } => {
                self.drop_constraint(&table, name, *if_exists, *cascade)
                    .await
            }
            Action::Retype(name, _) => self.retype(&table, name).await,
            Action::DropDefault(name) => {
                let at = column(def, name)?;
                if def.columns[at].identity.is_some() {
                    let is = "is an identity column";
                    let e = identity(SqlState::SYNTAX_ERROR, name, def, is);
                    let hint = "Use ALTER TABLE ... ALTER COLUMN ... DROP IDENTITY instead.";
                    return Err(e.with_hint(hint).into());
                }
                self.set_default(def, at, None).await
            }
            Action::SetDefault(name, e) => {
                let at = column(def, name)?;
                let c = &def.columns[at];
                if c.identity.is_some() {
                    let is = "is an identity column";
                    return Err(identity(SqlState::SYNTAX_ERROR, name, def, is).into());
                }
                let text = self.of.default_text(e, c, (self.by.style, self.by.now))?;
                self.set_default(def, at, text).await
            }
            Action::DropNotNull(name) => {
                let at = column(def, name)?;
                if def.columns[at].identity.is_some() {
                    let is = "is an identity column";
                    return Err(identity(SqlState::SYNTAX_ERROR, name, def, is).into());
                }
                if table.rows.primary_key.contains(&at) {
                    let e = format!("column \"{name}\" is in a primary key");
                    return Err(error(SqlState::INVALID_TABLE_DEFINITION, e));
                }
                self.put(def, at, |c| c.not_null = false)
            }
            Action::SetNotNull(name) => {
                let at = column(def, name)?;
                if !def.columns[at].not_null {
                    self.never_null(at);
                    // This tells who has an older snapshot to look at the columns: see `later`.
                    let key = table.primary_key_name.as_deref();
                    self.db.put_named(self.txn, &table, &def.name, key)?;
                }
                self.put(def, at, |c| c.not_null = true)
            }
            Action::AddIdentity {
                column: name,
                always,
                options,
            } => self.add_identity(def, name, *always, options).await,
            Action::SetIdentity {
                column: name,
                always,
                options,
            } => self.set_identity(def, name, *always, options).await,
            Action::DropIdentity {
                column: name,
                if_exists,
            } => self.drop_identity(def, name, *if_exists).await,
            Action::AddKey {
                primary,
                name,
                columns,
                at,
            } => {
                self.add_key(&table, *primary, name.as_deref(), (columns, *at))
                    .await
            }
            Action::AddCheck { .. } => self.add_check(&table, step).await,
            Action::AddForeign(new) => {
                let k = { self.db }
                    .add_foreign(self.txn, &table, new, self.by.path)
                    .await?;
                if k.valid {
                    self.out.foreign.push((k.table, k.id));
                }
                Ok(())
            }
            Action::AlterConstraint {
                name,
                deferrable,
                deferred,
            } => self.alter_foreign(&table, name, (*deferrable, *deferred)),
            Action::Validate(name) => self.validate(&table, name),
            Action::SetStatistics(name) => column(def, name).map(|_| ()),
            Action::Owner(_) | Action::Options { .. } => Ok(()),
        }
    }

    /// No row may have a null in column `at` from now on.
    fn never_null(&mut self, at: usize) {
        // A row with several nulls is told of the first of its columns.
        let i = self.out.not_null.partition_point(|c| *c < at);
        self.out.not_null.insert(i, at);
    }

    /// `ATExecChangeOwner`: everybody is the role they logged in as.
    fn owner(&self, to: Option<&str>) -> Result<(), Error> {
        match to {
            Some(name) if name != self.by.user => {
                let e = format!("role \"{name}\" does not exist");
                Err(error(SqlState::UNDEFINED_OBJECT, e))
            }
            _ => Ok(()),
        }
    }

    /// `ATExecSetRelOptions` of a view.
    async fn set_options(&self, new: ViewOptions, reset: bool) -> Result<(), Error> {
        let mut v = (*self.db.view(self.txn, self.id).await?).clone();
        let next = |old: Option<bool>, new: Option<bool>| match reset {
            true => old.filter(|_| new.is_none()),
            false => new.or(old),
        };
        v.options = ViewOptions {
            barrier: next(v.options.barrier, new.barrier),
            invoker: next(v.options.invoker, new.invoker),
        };
        self.db.put_view(self.txn, &v)
    }

    /// Writes column `at` of `def` with a change that no expression has a part in.
    fn put(&self, def: &TableDef, at: usize, f: impl FnOnce(&mut ColumnDef)) -> Result<(), Error> {
        let mut c = def.columns[at].clone();
        f(&mut c);
        self.db.put_column(self.txn, self.id, at, &c)
    }

    /// Makes `new` what the expressions of the table `old` are, as far as what they name goes.
    async fn uses(&self, old: &TableDef, new: &TableDef) -> Result<(), Error> {
        self.db
            .hold_used(self.txn, (Some(old), new), &[], self.by.seen)
            .await?;
        self.db.note_uses(self.txn, old, true)?;
        self.db.note_uses(self.txn, new, false)
    }

    async fn set_default(
        &self,
        def: &TableDef,
        at: usize,
        text: Option<String>,
    ) -> Result<(), Error> {
        let mut new = def.clone();
        new.columns[at].default = text;
        self.uses(def, &new).await?;
        self.db.put_column(self.txn, self.id, at, &new.columns[at])
    }

    fn check_key(&self, c: &CheckDef) -> Result<Vec<u8>, Error> {
        CHECKS.key(self.db.id(), &[id_datum(self.id), id_datum(c.id)])
    }

    /// `ATAddCheckConstraint`.
    async fn add_check(&mut self, table: &Table, step: &Action) -> Result<(), Error> {
        let Action::AddCheck {
            name,
            condition,
            not_valid,
            no_inherit,
        } = step
        else {
            return Err(corrupt());
        };
        let (db, txn, def) = (self.db, self.txn, &*table.def);
        let under = (self.by.style, self.by.now);
        let (expr, reads) = self.of.check_text(condition, def, under)?;
        let name = match name {
            Some(n) if table.has_constraint(n) => return Err(constraint_exists(n, def)),
            Some(n) => n.clone(),
            None => {
                let mut reads = reads.iter().map(|c| &*def.columns[*c].name);
                let one = reads.next().filter(|_| reads.next().is_none());
                let known = Box::pin(Snapshot::newest(txn, db)).await?;
                let mut names = (0..).map(|n| candidate(&def.name, one.as_slice(), "check", n));
                let free = |n: &String| !known.has_constraint(&def.schema, n);
                names.find(free).unwrap_or_default()
            }
        };
        let check = CheckDef {
            id: db.take_id()?,
            name,
            expr,
            valid: !not_valid,
            no_inherit: *no_inherit,
        };
        db.put_check(txn, self.id, &check)?;
        if check.valid {
            self.out.checks.push(check.id);
        }
        let mut new = def.clone();
        new.checks.push(check);
        self.uses(def, &new).await
    }

    /// `ATExecValidateConstraint`.
    fn validate(&mut self, table: &Table, name: &str) -> Result<(), Error> {
        let def = &*table.def;
        if let Some(c) = def.checks.iter().find(|c| c.name == name) {
            if c.valid {
                return Ok(());
            }
            self.out.checks.push(c.id);
            let valid = CheckDef {
                valid: true,
                ..c.clone()
            };
            return self.db.put_check(self.txn, self.id, &valid);
        }
        if let Some(k) = table.foreign.iter().find(|k| k.name == name) {
            return self.validate_foreign(k);
        }
        if table.has_constraint(name) {
            let e = format!(
                "constraint \"{name}\" of relation \"{}\" is not a foreign key or check constraint",
                def.name
            );
            return Err(error(SqlState::WRONG_OBJECT_TYPE, e));
        }
        let e = no_constraint(name, def);
        Err(error(SqlState::UNDEFINED_OBJECT, e))
    }
}
