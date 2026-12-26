//! `ALTER TABLE`: the changes that leave the rows as they are stored. What they have to pass from now
//! on is told to the caller, which has the executor to test them with.

mod add;
mod check;
mod drop;
mod follow;
mod foreign;
mod identity;
mod key;
mod rename;
mod retype;
mod rewrite;
mod view;

use std::sync::Arc;

use pscale_exec::divide::Share;
use pscale_exec::memory::MemoryBudget;
use pscale_exec::scalar::Style;
use pscale_sql::utility::{Action, AlterTable, Kind as Called, Pass, TableName, is_system_column};
use pscale_sql::{CheckDef, ColumnDef, SqlError, SqlState, TableDef};
use pscale_store::Txn;
use pscale_txn::LockMode;

pub use self::add::{Fill, Filled};
use self::follow::Follow;
use self::identity::identity;
pub(crate) use self::key::row_id;
use self::retype::Types;
pub use self::rewrite::{Cast, Rewritten};
use crate::define::{Notice, error};
use crate::names::candidate;
use crate::numbers::OwnNumbers;
use crate::relations::{Kind, Relation};
use crate::remove::skipped;
use crate::snapshot::Snapshot;
use crate::stored::{CHECKS, corrupt, id_datum};
use crate::table::Table;
use crate::{Building, Database, Error};

/// For whom a definition is changed.
#[derive(Clone, Copy)]
pub struct Asker<'a> {
    /// The search path.
    pub path: &'a [String],
    /// What expressions are read under.
    pub style: &'a Style,
    /// What sorting the entries of an index holds memory against.
    pub memory: &'a MemoryBudget,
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

impl<'a> Asker<'a> {
    pub(crate) fn building(&self) -> Building<'a> {
        Building {
            memory: self.memory,
            style: self.style,
        }
    }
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
    /// The columns by which a table that is attached is divided, and its share: all rows are to be of it.
    pub share: Option<(Vec<usize>, Share)>,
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
    /// Whether its partitions have its rows.
    divided: bool,
    /// The names of the checks and foreign keys that it has made, and the ids of the keys.
    named: Vec<String>,
    keys: Vec<u32>,
    /// What the parent went through, if this is one of its partitions and does the same.
    follow: Option<Follow>,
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
    ) -> Result<Vec<Altered>, Error> {
        if let (Called::Index, [(_, Action::Attach(part, _))]) = (a.of, &a.steps[..]) {
            Box::pin(self.attach_index(txn, &a.table, part, &by)).await?;
            return Ok(Vec::new());
        }
        let found = match &a.steps[..] {
            [(_, Action::Attach(..))] => self.find_and_lock_parent(txn, &a.table, by.path).await?,
            _ => {
                self.find_and_lock(txn, &a.table, by.path, LockMode::Update)
                    .await?
            }
        };
        let Some(found) = found else {
            if a.if_exists {
                notices.push(skipped(&a.table));
                return Ok(Vec::new());
            }
            return Err(self.undefined(txn, "relation", &a.table).await);
        };
        match a.of {
            Called::Sequence if found.kind() != Kind::Sequence => {
                return Err(not_a(&a.table, "a sequence"));
            }
            Called::View if found.kind() != Kind::View => return Err(not_a(&a.table, "a view")),
            Called::Materialized if found.kind() != Kind::Materialized => {
                return Err(not_a(&a.table, "a materialized view"));
            }
            _ => {}
        }
        let unfit = match found.kind() {
            Kind::View => a.not_of_views,
            Kind::Materialized => a.not_of_materialized,
            _ => a.of_tables.filter(|_| !found.is_table()),
        };
        if let Some(action) = unfit {
            let e = format!(
                "ALTER action {action} cannot be performed on relation \"{}\"",
                a.table.name
            );
            return Err(SqlError::new(SqlState::WRONG_OBJECT_TYPE, e)
                .with_detail(found.kind().unfit())
                .into());
        }
        let table = match found.has_rows() {
            true => Some(Arc::new(self.table(txn, found.id).await?)),
            false => None,
        };
        if let (Some(of), [(_, Action::Attach(part, Some(bound)))]) = (&table, &a.steps[..]) {
            let done = Box::pin(self.attach(txn, of, (part, bound), &by));
            return Ok(vec![done.await?]);
        }
        if let (Some(of), [(_, Action::Detach(part, how))]) = (&table, &a.steps[..]) {
            let part = Box::pin(self.detach(txn, of, (part, *how), by.path)).await?;
            return Box::pin(self.leave_key(txn, a, by, part, notices)).await;
        }
        if let Some(of) = table.as_ref().filter(|t| t.is_divided()) {
            return self.alter_whole(txn, a, by, Arc::clone(of), notices).await;
        }
        let change = Change::new((self, txn), a, by, (found.id, table), notices);
        let (out, _) = change.run().await?;
        self.changed(txn, &found).await?;
        Ok(vec![out])
    }

    /// Makes what was done to the relation `of` a new version of the catalog.
    async fn changed(&self, txn: &Txn, of: &Relation) -> Result<(), Error> {
        if !matches!(of.kind(), Kind::Sequence | Kind::View) {
            self.fence(txn, (of.table, of.group)).await?;
        }
        self.bump(txn).await
    }
}

/// The error that `ALTER SEQUENCE` or `ALTER VIEW` found another kind of relation.
pub(crate) fn not_a(name: &TableName, kind: &str) -> Error {
    let e = format!("\"{}\" is not {kind}", name.name);
    error(SqlState::WRONG_OBJECT_TYPE, e)
}

impl<'a> Change<'a> {
    /// Of the relation with the id given, and what it is if that is a table.
    fn new(
        (db, txn): (&'a Database, &'a Txn),
        of: &'a AlterTable,
        by: Asker<'a>,
        (id, found): (u32, Option<Arc<Table>>),
        notices: &'a mut Vec<Notice>,
    ) -> Self {
        Change {
            db,
            txn,
            of,
            by,
            id,
            divided: found.as_ref().is_some_and(|t| t.is_divided()),
            found,
            types: Types::default(),
            notices,
            out: Altered {
                table: id,
                ..Altered::default()
            },
            made: Vec::new(),
            named: Vec::new(),
            keys: Vec::new(),
            follow: None,
        }
    }

    /// Does all that the command says.
    async fn run(mut self) -> Result<(Altered, follow::Made), Error> {
        self.read_types().await?;
        for (pass, step) in &self.of.steps {
            if *pass > Pass::Columns {
                self.after_types().await?;
            }
            self.catch_up(*pass).await?;
            self.step(step).await?;
        }
        self.after_types().await?;
        self.catch_up(Pass::Rest).await?;
        if self.found.is_some() {
            self.db.sweep_comments(self.txn, self.id).await?;
        }
        let made = follow::Made {
            named: self.named,
            keys: self.keys,
        };
        Ok((self.out, made))
    }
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
        if self.found.is_none() {
            // Of a view: a sequence has nothing else.
            return self.view_default(step).await;
        }
        let table = self.db.table(self.txn, self.id).await?;
        let def = &table.def;
        self.may(&table, step)?;
        self.may_unlike(&table, step).await?;
        let Some(step) = self.followed(&table, step).await? else {
            return Ok(());
        };
        match &*step {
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
            Action::SetDefault(..) => self.new_default(def, &step).await,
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
            Action::AddCheck { .. } => self.add_check(&table, &step).await,
            Action::AddForeign(new) => {
                let k = { self.db }
                    .add_foreign(self.txn, &table, new, self.by.path)
                    .await?;
                self.named.push(k.name.clone());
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
            // Each is all that its command does.
            Action::Attach(..) | Action::Detach(..) => Err(corrupt()),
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
}
