//! The schemas of a database, of which it had one when it was new.

use pscale_catalog::Schema;
use pscale_exec::Result;
use pscale_exec::types::Datum::{self, Null, Oid};
use pscale_exec::types::TypeKind;

use super::relations::To;
use super::{Of, Wanted, text};
use crate::directory::PUBLIC;
use crate::objects::roles;
use crate::tables::rights;

/// Whether schema `name` is as it is recorded.
fn is_recorded(name: &str, s: Schema) -> bool {
    name == "public" && s.id == PUBLIC && s.owner == OWNER && s.open
}

/// `pg_database_owner`.
const OWNER: u32 = 6171;

pub(super) fn schemas(of: &Of<'_>, wanted: &Wanted, to: To<'_>) -> Result<()> {
    for (name, s) in of.catalog.schemas() {
        if wanted.has(s.id) && !is_recorded(name, s) {
            // There is no `GRANT`.
            let list = match s.open {
                true => {
                    let owner = roles().get(s.owner).map_or("postgres", |r| r.name);
                    rights(&format!("{{{owner}=UC/{owner},=U/{owner}}}"))?
                }
                false => Null,
            };
            to(&[Oid(s.id), text(name), Oid(s.owner), list])?;
        }
    }
    Ok(())
}

/// `pg_init_privs` of the first schema, by which `pg_dump` sees that nobody granted what it has. It is
/// all that is shown of that table.
pub(super) fn first_rights(of: &Of<'_>, to: To<'_>) -> Result<()> {
    if of.catalog.schemas().any(|(_, s)| s.id == PUBLIC && s.open) {
        let list = rights("{pg_database_owner=UC/pg_database_owner,=U/pg_database_owner}")?;
        let i = Datum::Word(TypeKind::Char, b'i'.into());
        to(&[Oid(PUBLIC), Oid(NAMESPACE), Datum::Int4(0), i, list])?;
    }
    Ok(())
}

/// `pg_namespace`.
const NAMESPACE: u32 = 2615;

/// The key of the recorded one, if it is not as it was.
pub(super) fn in_place(of: &Of<'_>) -> Vec<Vec<Datum>> {
    let is = |(name, s)| is_recorded(name, s);
    match of.catalog.schemas().any(is) {
        true => Vec::new(),
        false => vec![vec![Oid(PUBLIC)]],
    }
}
