//! Comments, which every database has on what is in all of them too.

use pscale_exec::Result;
use pscale_exec::types::Datum::{self, Int4, Oid};

use super::relations::To;
use super::{Of, Wanted, text};
use crate::fixed::DATABASE;
use crate::tables::FIRST_OWN;

pub(super) fn comments(of: &Of<'_>, wanted: &Wanted, to: To<'_>) -> Result<()> {
    for ((class, id, sub), comment) in of.catalog.comments() {
        if let Some(comment) = comment.filter(|_| class != DATABASE && wanted.has(id)) {
            to(&[Oid(id), Oid(class), Int4(sub), text(comment)])?;
        }
    }
    Ok(())
}

pub(super) fn shared(of: &Of<'_>, wanted: &Wanted, to: To<'_>) -> Result<()> {
    for ((class, id, _), comment) in of.catalog.comments() {
        if let Some(comment) = comment.filter(|_| class == DATABASE && wanted.has(id)) {
            to(&[Oid(id), Oid(class), text(comment)])?;
        }
    }
    Ok(())
}

/// The keys of the recorded comments that this database has something else for, or nothing.
pub(super) fn in_place(of: &Of<'_>) -> Vec<Vec<Datum>> {
    let all = of.catalog.comments().map(|c| c.0);
    let fixed = all.filter(|(_, id, _)| *id < FIRST_OWN);
    fixed
        .map(|(class, id, sub)| vec![Oid(id), Oid(class), Int4(sub)])
        .collect()
}
