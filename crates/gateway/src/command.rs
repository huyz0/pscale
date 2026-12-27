//! The commands that are not planned: transactions, settings and definitions (`utility.c`).

mod comment;
mod schema;
mod set;

use std::pin::pin;
use std::time::Duration;

use pscale_catalog::{Notice, Snapshot};
use pscale_exec::batch::Batch;
use pscale_sql::SqlError;
use pscale_sql::types::TEXT;
use pscale_sql::utility::{Action, Detached, TableName, Utility};
use pscale_syscat::is_built_in;
use pscale_wire::{Field, PgError, Severity};

use crate::answer::{Rows, Tag};
use crate::block::{Modes, level_name};
use crate::databases::Wanted;
use crate::error::{Result, fail};
use crate::explain;
use crate::guc::Gucs;
use crate::rows::field;
use crate::session::Session;

/// How long a `CREATE DATABASE` looks for a node that serves the directory, in microseconds: a lost one
/// is replaced within 5 s.
const DIRECTORY_WAIT: i64 = 15_000_000;
/// Between two looks.
const DIRECTORY_LOOK: Duration = Duration::from_millis(50);

/// The transaction's own modes, which `SHOW` and `SET` treat as settings.
#[derive(Clone, Copy)]
enum ModeName {
    Isolation,
    ReadOnly,
    Deferrable,
}

fn mode_name(name: &str) -> Option<ModeName> {
    Some(match &*name.to_ascii_lowercase() {
        "transaction_isolation" => ModeName::Isolation,
        "transaction_read_only" => ModeName::ReadOnly,
        "transaction_deferrable" => ModeName::Deferrable,
        _ => return None,
    })
}

/// Whether it is a mode of the transaction.
pub(crate) fn is_mode(name: &str) -> bool {
    mode_name(name).is_some()
}

/// The value that `SHOW name` answers.
pub(crate) fn shown(
    gucs: &Gucs,
    modes: Modes,
    name: &str,
) -> std::result::Result<String, SqlError> {
    Ok(match mode_name(name) {
        Some(ModeName::Isolation) => level_name(modes.level).to_string(),
        Some(ModeName::ReadOnly) => on_off(modes.read_only).to_string(),
        Some(ModeName::Deferrable) => on_off(modes.deferrable).to_string(),
        None => gucs.show(name)?.1,
    })
}

fn on_off(b: bool) -> &'static str {
    if b { "on" } else { "off" }
}

/// The columns of what `SHOW` answers.
fn shown_fields(name: &str) -> Vec<Field> {
    let names: &[&str] = &["name", "setting", "description"];
    if name.eq_ignore_ascii_case("all") {
        return names.iter().map(|n| field(n, TEXT, -1)).collect();
    }
    let shown = match mode_name(name) {
        Some(_) => name.to_ascii_lowercase(),
        None => Gucs::canonical(name),
    };
    vec![field(&shown, TEXT, -1)]
}

fn warn(message: &'static str) -> PgError {
    PgError::new(Severity::Warning, *b"25P01", message)
}

impl Session {
    /// `UtilityTupleDescriptor`: the columns of what `u` answers.
    pub(crate) fn fields(&self, u: &Utility) -> Option<Vec<Field>> {
        match u {
            Utility::Show(name) => Some(shown_fields(name)),
            Utility::Fetch(f) if !f.moves => self.cursors.fields(&f.name).map(<[_]>::to_vec),
            Utility::Execute(e) => self.statements.fields(&e.name),
            Utility::Explain(e) => Some(explain::fields(e)),
            _ => None,
        }
    }

    /// Refuses to change tables, or indexes, that every database has.
    async fn not_built_in(&mut self, names: &[TableName], index: bool) -> Result<()> {
        let is = |path: &[String], n: &TableName, catalog: Option<&Snapshot>| {
            is_built_in(n.schema.as_deref(), &n.name, path, index, |schema| {
                catalog.is_some_and(|c| c.relation(schema, &n.name).is_some())
            })
        };
        let path = &self.gucs.get().bind.search_path;
        if !names.iter().any(|n| is(path, n, None)) {
            return Ok(());
        }
        // The path may lead to a table of the user's before.
        let seen = self.see().await?;
        let path = &self.gucs.get().bind.search_path;
        match names.iter().find(|n| is(path, n, Some(&seen.catalog))) {
            Some(n) => fail(
                b"42501",
                format!("permission denied: \"{}\" is a system catalog", n.name),
            ),
            None => Ok(()),
        }
    }

    /// Runs `u`: its rows and tag, after what it warns of.
    pub(crate) async fn command(
        &mut self,
        u: &Utility,
        notices: &mut Vec<PgError>,
    ) -> Result<Rows> {
        let mut tag = u.tag();
        match u {
            Utility::Begin { modes, .. } => notices.extend(self.block.begin(modes)?),
            Utility::Commit { chain } | Utility::Rollback { chain } => {
                let commit = matches!(u, Utility::Commit { .. });
                if commit {
                    let needless = self.block.end_needless();
                    if let Err(e) = self.settle().await {
                        notices.extend(needless);
                        return Err(e);
                    }
                }
                let (committed, notice) = self.end(commit, *chain).await?;
                if !committed {
                    tag = "ROLLBACK";
                }
                notices.extend(notice);
            }
            Utility::Savepoint(name) => {
                let held =
                    self.hold(512 + name.len() + self.gucs.bytes_since(self.block.saved()))?;
                self.block.savepoint(name.clone(), &self.gucs, held)?;
            }
            Utility::Release(name) => self.block.release(name)?,
            Utility::RollbackTo(name) => {
                self.block.rollback_to(name, &mut self.gucs)?;
                self.drop_cursors(false);
            }
            Utility::SetTransaction(modes) => {
                self.needs_block("SET TRANSACTION", notices);
                self.block.set_modes(modes)?;
            }
            Utility::SetConstraints(names, wait) => {
                self.needs_block("SET CONSTRAINTS", notices);
                self.set_constraints(names, *wait).await?;
            }
            Utility::SetSnapshot(id) => {
                self.needs_block("SET TRANSACTION", notices);
                let limits = self.gucs.get().limits;
                let see = self.block.import(id, &self.db.data, limits);
                Box::pin(see).await?;
            }
            Utility::SetCharacteristics(modes) => self.set_defaults(modes)?,
            Utility::Set {
                name,
                values,
                local,
            } => {
                if *local {
                    self.needs_block("SET LOCAL", notices);
                }
                self.set(name, values, *local)?;
            }
            Utility::Reset(name) => self.set(name, &[], false)?,
            Utility::ResetAll => self.gucs.reset_all(),
            Utility::Show(name) => {
                let rows = self.show(name)?;
                return Ok(Rows::kept(rows, Tag::Plain(tag)));
            }
            Utility::DiscardAll => {
                self.alone("DISCARD ALL")?;
                self.gucs.reset_all();
                self.block.lent.numbers.discard();
                self.cursors.close_all();
                self.statements.drop_all();
            }
            Utility::DeallocateAll => self.statements.drop_all(),
            Utility::Deallocate(name) => self.statements.drop_one(name)?,
            Utility::Prepare(p) => Box::pin(self.prepare_named(p)).await?,
            Utility::Execute(e) => return Box::pin(self.execute(e)).await,
            Utility::Explain(e) => return Box::pin(self.explain(e, None)).await,
            Utility::Declare(d) => return Box::pin(self.declare(d, None)).await,
            Utility::Fetch(f) => {
                if self.block.outdated {
                    // What its query calls finds sequences as they are now.
                    self.see().await?;
                }
                return self.fetch(f);
            }
            Utility::Close(name) => self.close(name.as_deref())?,
            Utility::Copy(_) => unreachable!("a COPY is begun apart"),
            Utility::Discard(what) => {
                if *what == "DISCARD SEQUENCES" {
                    self.block.lent.numbers.discard();
                }
            }
            Utility::CreateExtension => {}
            Utility::Vacuum(v) => Box::pin(self.vacuum(v, notices)).await?,
            Utility::Lock(l) => Box::pin(self.lock(l)).await?,
            Utility::CreateTable(c) => {
                self.check_writable(tag)?;
                if c.may_name_objects() {
                    // Not otherwise: a block that defines many tables would load them all each time.
                    self.see().await?;
                }
                let txn = self.define()?;
                let d = self.gucs.get();
                let reads = (&d.style, Some(self.block.now()));
                let path = &d.bind.search_path;
                let own = &self.block.lent.numbers.own;
                let seen = self.gucs.seen();
                let made = (self.db.data).create_table(&txn, c, path, reads, own, seen.as_deref());
                // A definition is rare, and its future would make every session larger.
                let made = Box::pin(made);
                let notice = self.stop.unless(pin!(made)).await?;
                self.block.define();
                self.tell(notice, notices);
            }
            Utility::AlterTable(a) => {
                self.check_writable(tag)?;
                if let [(_, Action::Detach(_, Detached::Concurrently))] = &a.steps[..] {
                    self.alone("ALTER TABLE ... DETACH CONCURRENTLY")?;
                }
                let gone = a.steps.iter().filter_map(|(_, s)| match s {
                    Action::DropConstraint { name, .. } => Some(&**name),
                    _ => None,
                });
                let gone: Vec<&str> = gone.collect();
                self.not_waited_for(std::slice::from_ref(&a.table), tag, &gone)
                    .await?;
                self.alter(a, notices).await?;
            }
            Utility::Rename(r) => {
                self.check_writable(tag)?;
                self.rename(r, notices).await?;
            }
            Utility::CreateIndex(c) => {
                self.check_writable(tag)?;
                self.not_built_in(std::slice::from_ref(&c.table), false)
                    .await?;
                if c.concurrently {
                    self.alone("CREATE INDEX CONCURRENTLY")?;
                }
                self.not_waited_for(std::slice::from_ref(&c.table), tag, &[])
                    .await?;
                if c.expr.is_some() {
                    // It may name a configuration.
                    self.see().await?;
                }
                let txn = self.define()?;
                let (d, by) = (self.gucs.get(), self.building());
                let (path, data) = (&d.bind.search_path, &self.db.data);
                let made = Box::pin(async {
                    if c.concurrently {
                        let made = data.create_index_online(c, path, (by, d.limits.lock));
                        if let Some(notice) = made.await? {
                            return Ok(notice);
                        }
                    }
                    data.create_index(&txn, c, path, by).await
                });
                let notice = self.stop.unless(pin!(made)).await?;
                self.block.define();
                self.tell(notice, notices);
            }
            Utility::CreateSequence(_) | Utility::AlterSequence(_) => {
                self.check_writable(tag)?;
                let txn = self.define()?;
                let path = &self.gucs.get().bind.search_path;
                let (db, own) = (&self.db.data, &self.block.lent.numbers.own);
                let made = Box::pin(async {
                    match u {
                        Utility::CreateSequence(c) => db.create_sequence(&txn, c, path, own).await,
                        Utility::AlterSequence(a) => db.alter_sequence(&txn, a, path, own).await,
                        _ => Ok(None),
                    }
                });
                let notice = self.stop.unless(pin!(made)).await?;
                self.block.define();
                self.tell(notice, notices);
            }
            Utility::CreateView(v) => {
                self.check_writable(tag)?;
                Box::pin(self.create_view(v)).await?;
            }
            Utility::CreateAs(c) => {
                return Box::pin(self.create_as(c, (&[], &[]), notices)).await;
            }
            Utility::Refresh(r) => {
                self.check_writable(tag)?;
                self.not_built_in(std::slice::from_ref(&r.name), false)
                    .await?;
                Box::pin(self.refresh(r)).await?;
            }
            Utility::DropTable(d)
            | Utility::DropIndex(d)
            | Utility::DropSequence(d)
            | Utility::DropView(d)
            | Utility::DropMaterialized(d) => {
                self.check_writable(tag)?;
                if d.concurrently {
                    self.alone("DROP INDEX CONCURRENTLY")?;
                }
                self.not_built_in(&d.names, matches!(u, Utility::DropIndex(_)))
                    .await?;
                let unused = self.not_waited_for(&d.names, tag, &[]).await;
                let txn = self.define()?;
                let path = &self.gucs.get().bind.search_path;
                let mut all = Vec::new();
                let (db, own) = (&self.db.data, &self.block.lent.numbers.own);
                let dropped = Box::pin(async {
                    match u {
                        Utility::DropIndex(_) => db.drop_index(&txn, d, path, &mut all).await,
                        Utility::DropSequence(_) => {
                            db.drop_sequence(&txn, d, path, own, &mut all).await
                        }
                        Utility::DropView(_) | Utility::DropMaterialized(_) => {
                            let made = matches!(u, Utility::DropMaterialized(_));
                            db.drop_view(&txn, d, made, path, &mut all).await
                        }
                        _ => db.drop_table(&txn, d, path, own, &mut all).await,
                    }
                });
                let done = self.stop.unless(pin!(dropped)).await;
                self.tell(all, notices);
                done?;
                // Postgres tells first what else would go.
                unused?;
                self.block.define();
            }
            Utility::Comment(c) => {
                self.check_writable(tag)?;
                Box::pin(self.comment(c)).await?;
            }
            Utility::CreateSchema(c) => {
                self.check_writable(tag)?;
                self.create_schema(c, notices).await?;
            }
            Utility::DropSchema(d) => {
                self.check_writable(tag)?;
                self.drop_schemas(d, notices).await?;
            }
            Utility::AlterSchema(a) => {
                self.check_writable(tag)?;
                self.alter_schema(a).await?;
            }
            Utility::SetSchema(s) => {
                self.check_writable(tag)?;
                self.set_schema(s, notices).await?;
            }
            Utility::Truncate(t) => {
                self.check_writable(tag)?;
                self.not_built_in(&t.names, false).await?;
                let txn = self.define()?;
                let path = &self.gucs.get().bind.search_path;
                let mut all = Vec::new();
                let own = &self.block.lent.numbers.own;
                let waits = |id| self.block.waits.is_about(id);
                let done = self.db.data.truncate(&txn, t, path, own, &waits, &mut all);
                let done = Box::pin(done);
                let changed = self.stop.unless(pin!(done)).await;
                self.tell(all, notices);
                if changed? {
                    self.block.define();
                }
            }
            Utility::CreateDatabase {
                name,
                anchor,
                spread,
            } => {
                self.alone("CREATE DATABASE")?;
                self.check_writable(tag)?;
                let (anchor, spread) = (*anchor, *spread);
                self.create_database(name, Wanted { anchor, spread })
                    .await?;
            }
        }
        Ok(Rows::kept(Batch::empty(), Tag::Plain(tag)))
    }

    /// `CREATE DATABASE`. Waits a while for a node that serves the directory of databases, as this one
    /// need not.
    async fn create_database(&mut self, name: &str, wanted: Wanted) -> Result<()> {
        let start = self.node.now();
        loop {
            let sought = async {
                let r = self.node.databases.seek().await;
                Ok::<_, PgError>(r)
            };
            let made = match self.stop.unless(pin!(sought)).await? {
                // Not under `unless`: what another node was asked for may be done.
                Ok(()) => self.node.databases.create(name, wanted).await,
                e => e,
            };
            let nobody = |e: &PgError| e.code == pscale_wire::code::CANNOT_CONNECT_NOW;
            if !(self.node.databases.is_shared() && made.as_ref().is_err_and(nobody)) {
                return Ok(made?);
            }
            if self.node.now() - start > DIRECTORY_WAIT {
                // Not `57P03`, by which a session says that it goes on at another node.
                let e = "no node serves the directory of databases now";
                return Err(PgError::error(*b"55000", e).into());
            }
            let pause = async {
                tokio::time::sleep(DIRECTORY_LOOK).await;
                Ok::<(), PgError>(())
            };
            self.stop.unless(pin!(pause)).await?;
        }
    }

    /// The transaction of a definition, a statement of its own there.
    pub(crate) fn define(&mut self) -> Result<std::sync::Arc<pscale_store::Txn>> {
        self.keep_last()?;
        let txn = self.txn()?;
        txn.statement()?;
        Ok(txn)
    }

    pub(crate) fn tell(&self, all: impl IntoIterator<Item = Notice>, notices: &mut Vec<PgError>) {
        notices.extend(all.into_iter().map(|n| {
            let mut code = [0; 5];
            code.copy_from_slice(n.code.as_bytes());
            let e = PgError::new(Severity::Notice, code, n.message);
            match n.detail {
                Some(d) => e.with_detail(d),
                None => e,
            }
        }));
    }

    /// `PreventCommandIfReadOnly`.
    pub(crate) fn check_writable(&self, what: &str) -> Result<()> {
        if !self.block.modes().read_only {
            return Ok(());
        }
        fail(
            b"25006",
            format!("cannot execute {what} in a read-only transaction"),
        )
    }

    /// `WarnNoTransactionBlock`.
    fn needs_block(&self, what: &str, notices: &mut Vec<PgError>) {
        if !self.block.is_shared() {
            notices.push(match what {
                "SET LOCAL" => warn("SET LOCAL can only be used in transaction blocks"),
                "SET CONSTRAINTS" => warn("SET CONSTRAINTS can only be used in transaction blocks"),
                _ => warn("SET TRANSACTION can only be used in transaction blocks"),
            });
        }
    }

    /// `PreventInTransactionBlock`.
    pub(crate) fn alone(&self, what: &str) -> Result<()> {
        if !self.block.is_shared() {
            return Ok(());
        }
        let e = format!("{what} cannot run inside a transaction block");
        fail(b"25001", e)
    }
}
