//! `CREATE`, `ALTER` and `DROP SCHEMA`, and `ALTER ... SET SCHEMA`.

use std::pin::pin;

use pscale_exec::func::quote_ident;
use pscale_sql::utility::{AlterSchema, CreateSchema, DropSchema, Owner, SchemaChange, SetSchema};
use pscale_wire::PgError;

use crate::error::{Result, fail};
use crate::session::Session;

impl Session {
    /// The number of a role, and its name.
    fn role(&self, of: &Owner) -> Result<(u32, String)> {
        let name = match of {
            Owner::Me => self.gucs.user(),
            Owner::Role(name) => name,
        };
        match self.gucs.directory().role(name) {
            Some(oid) => Ok((oid, name.to_string())),
            None => fail(b"42704", format!("role \"{name}\" does not exist")),
        }
    }

    pub(super) async fn create_schema(
        &mut self,
        c: &CreateSchema,
        notices: &mut Vec<PgError>,
    ) -> Result<()> {
        let (owner, called) = self.role(&c.owner)?;
        let name = c.name.as_ref().unwrap_or(&called);
        let txn = self.define()?;
        let made = Box::pin((self.db.data).create_schema(&txn, name, owner, c.if_not_exists));
        let notice = self.stop.unless(pin!(made)).await?;
        if notice.is_some() {
            // Nor is anything made in it.
            self.tell(notice, notices);
            return Ok(());
        }
        self.block.define();
        let strings = self.gucs.get().bind.standard_conforming_strings;
        let elements = c.elements(name, strings)?;
        if elements.is_empty() {
            return Ok(());
        }
        // They look for names in the new schema first.
        let before = self.gucs.save();
        let (_, path) = self.gucs.show("search_path")?;
        let path = match path.trim().is_empty() {
            true => quote_ident(name),
            false => format!("{}, {path}", quote_ident(name)),
        };
        self.gucs.set_text("search_path", Some(&path), false)?;
        let mut done = Ok(());
        for e in &elements {
            done = match e.read(name) {
                Ok(e) => Box::pin(self.command(&e, notices)).await.map(|_| ()),
                Err(e) => Err(e.into()),
            };
            if done.is_err() {
                break;
            }
        }
        self.gucs.restore(before);
        done
    }

    pub(super) async fn drop_schemas(
        &mut self,
        d: &DropSchema,
        notices: &mut Vec<PgError>,
    ) -> Result<()> {
        let mut unused = Ok(());
        if !self.block.waits.is_empty() {
            let seen = self.see().await?;
            let mut gone = { seen.catalog.tables() }.filter(|t| d.names.contains(&t.def.schema));
            if let Some(t) = gone.find(|t| self.block.waits.is_about(t.def.id)) {
                let e = format!(
                    "cannot DROP TABLE \"{}\" because it has pending trigger events",
                    t.def.name
                );
                unused = fail(b"55006", e);
            }
        }
        let txn = self.define()?;
        let path = &self.gucs.get().bind.search_path;
        let own = &self.block.lent.numbers.own;
        let mut all = Vec::new();
        let dropped = Box::pin((self.db.data).drop_schemas(&txn, d, path, own, &mut all));
        let done = self.stop.unless(pin!(dropped)).await;
        self.tell(all, notices);
        done?;
        // Postgres tells first what else would go.
        unused?;
        self.block.define();
        Ok(())
    }

    pub(super) async fn alter_schema(&mut self, a: &AlterSchema) -> Result<()> {
        let owner = match &a.change {
            SchemaChange::Owner(to) => Some(self.role(to)?.0),
            SchemaChange::Name(_) => None,
        };
        let txn = self.define()?;
        let db = &self.db.data;
        let done = Box::pin(async {
            match (&a.change, owner) {
                (SchemaChange::Name(to), _) => db.rename_schema(&txn, &a.name, to).await,
                (_, Some(owner)) => db.give_schema(&txn, &a.name, owner).await,
                _ => Ok(()),
            }
        });
        self.stop.unless(pin!(done)).await?;
        self.block.define();
        Ok(())
    }

    pub(super) async fn set_schema(
        &mut self,
        s: &SetSchema,
        notices: &mut Vec<PgError>,
    ) -> Result<()> {
        self.not_built_in(std::slice::from_ref(&s.relation), false)
            .await?;
        let txn = self.define()?;
        let path = &self.gucs.get().bind.search_path;
        let done = Box::pin(self.db.data.set_schema(&txn, s, path));
        let notice = self.stop.unless(pin!(done)).await?;
        self.block.define();
        self.tell(notice, notices);
        Ok(())
    }
}
