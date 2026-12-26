//! What goes with a schema.

use std::collections::BTreeSet;

use pscale_store::Txn;

use super::{Dependent, Found, Target, User};
use crate::stored::VIEW_USES;
use crate::{Database, Error};

/// What goes with its schema.
pub(crate) struct Member {
    pub id: u32,
    pub is_view: bool,
    /// How messages call it.
    pub what: String,
    /// The schema, likewise.
    pub of: String,
    /// What others may use of it.
    pub parts: Vec<(u32, String)>,
}

impl Database {
    /// The members of schemas, the last made first, and what names them, in the same order. What a member
    /// has goes with it, and is not among them.
    pub(crate) async fn uses_of_members(
        &self,
        txn: &Txn,
        members: Vec<Member>,
        path: &[String],
    ) -> Result<Vec<Dependent>, Error> {
        let mut found = Found {
            met: BTreeSet::new(),
            gone: &[],
            path,
            out: Vec::new(),
        };
        let mut all = BTreeSet::new();
        for m in members {
            all.insert(m.id);
            if m.is_view && !found.met.insert((m.id, VIEW_USES)) {
                continue;
            }
            for (id, name) in m.parts {
                let part = None;
                self.find_uses(txn, &Target { id, part, name }, &mut found)
                    .await?;
            }
            found.out.push(Dependent {
                table: m.id,
                part: 0,
                what: m.what,
                of: m.of,
                of_view: false,
                kind: if m.is_view { User::View } else { User::Member },
            });
        }
        found
            .out
            .retain(|d| matches!(d.kind, User::View | User::Member) || !all.contains(&d.table));
        found.out.reverse();
        Ok(found.out)
    }
}
