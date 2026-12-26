//! Whose a schema is.

use pscale_catalog::Schema;

use crate::files;
use crate::names::Path;

/// The recorded owner of schema `oid`.
fn recorded_owner(oid: u32) -> Option<u32> {
    let (f, mut rows) = files::rows("pg_namespace");
    let [own, owner] = ["oid", "nspowner"].map(|c| f.column(c));
    let row = rows.find(|r| r.number(own) == oid)?;
    Some(row.number(owner))
}

impl Path {
    /// The owner of schema `oid`, who may do everything with it. All else belongs to the user.
    pub(super) fn owner_of_schema(&self, oid: u32) -> Option<u32> {
        let own = self.own_schema(oid).map(|s| s.owner);
        own.or_else(|| recorded_owner(oid))
    }

    /// Schema `oid`, if it is not one of the system's.
    pub(super) fn own_schema(&self, oid: u32) -> Option<Schema> {
        let seen = self.directory.seen()?;
        let mut all = seen.schemas().map(|(_, s)| s);
        all.find(|s| s.id == oid)
    }
}
