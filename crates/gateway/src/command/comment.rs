//! `COMMENT ON`.

use std::pin::pin;

use pscale_catalog::is_system;
use pscale_sql::utility::{Comment, CommentOn, Commented, Fixed};

use crate::error::{Result, fail};
use crate::session::Session;

impl Session {
    pub(super) async fn comment(&mut self, c: &Comment) -> Result<()> {
        let fixed = match &c.on {
            CommentOn::Relation(kind, name) => {
                let index = *kind == Commented::Index;
                self.not_built_in(std::slice::from_ref(name), index).await?;
                None
            }
            CommentOn::Column(name, _) | CommentOn::Constraint(name, _) => {
                self.not_built_in(std::slice::from_ref(name), false).await?;
                None
            }
            // Nobody drops one of the system's, nor makes a user's one.
            CommentOn::Fixed(Fixed::Schema, name) if !is_system(name) => None,
            CommentOn::Fixed(kind, name) => Some(self.fixed(*kind, name)?),
        };
        let txn = self.define()?;
        let path = &self.gucs.get().bind.search_path;
        let (db, to) = (&self.db.data, c.to.as_deref());
        let done = Box::pin(async {
            match fixed {
                Some(at) => db.comment_fixed(&txn, at, to).await,
                None => db.comment(&txn, &c.on, to, path).await,
            }
        });
        self.stop.unless(pin!(done)).await?;
        self.block.define();
        Ok(())
    }

    /// The numbers of the system table and of the object `name` in it.
    fn fixed(&self, kind: Fixed, name: &str) -> Result<(u32, u32)> {
        // As `pg_database` has it.
        let own = self.db.data.id() as u32;
        match (self.gucs.directory().numbered(kind, name, own), kind) {
            (Some(at), _) => Ok(at),
            (None, Fixed::Schema) => fail(b"3F000", format!("schema \"{name}\" does not exist")),
            (None, Fixed::Extension) => {
                fail(b"42704", format!("extension \"{name}\" does not exist"))
            }
            (None, Fixed::Database) => fail(
                b"0A000",
                "COMMENT ON a database other than the current one is not supported",
            ),
        }
    }
}
