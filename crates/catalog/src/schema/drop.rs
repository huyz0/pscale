//! `DROP SCHEMA`.

use pscale_sql::utility::DropSchema;
use pscale_sql::{SqlError, SqlState};
use pscale_store::Txn;
use pscale_txn::LockMode;

use super::{is_system, no_schema};
use crate::define::Notice;
use crate::depend::Member;
use crate::numbers::OwnNumbers;
use crate::sequence::called;
use crate::snapshot::Snapshot;
use crate::view::view_called;
use crate::{Database, Error};

impl Database {
    /// `DROP SCHEMA`: with `CASCADE` all that is in it goes too. `notices` are the client's even when it
    /// fails.
    pub async fn drop_schemas(
        &self,
        txn: &Txn,
        d: &DropSchema,
        path: &[String],
        own: &OwnNumbers,
        notices: &mut Vec<Notice>,
    ) -> Result<(), Error> {
        let (mut drop, mut dropped) = (Vec::new(), Vec::new());
        for name in &d.names {
            if is_system(name) {
                let e = format!(
                    "cannot drop schema {name} because it is required by the database system"
                );
                return Err(SqlError::new(SqlState::DEPENDENT_OBJECTS_STILL_EXIST, e).into());
            }
            match self.hold_schema(txn, name, LockMode::Update).await? {
                Some(s) => {
                    // One that is given twice counts as two in the message.
                    dropped.push(format!("schema {name}"));
                    if !drop.contains(&(&**name, s)) {
                        drop.push((name, s));
                    }
                }
                None if d.if_exists => {
                    let e = format!("schema \"{name}\" does not exist, skipping");
                    notices.push(Notice::plain(e));
                }
                None => return Err(no_schema(name)),
            }
        }
        if drop.is_empty() {
            return Ok(());
        }
        let mut known = Snapshot::default();
        for (name, _) in &drop {
            known = self.hold_members(txn, name).await?;
        }
        let gone = drop.iter().flat_map(|(name, _)| known.members(name));
        let mut gone: Vec<u32> = gone.collect();
        self.with_parts(txn, &mut gone).await?;
        let members = gone.iter().filter_map(|id| member(&known, *id, path));
        let members = members.collect();
        let uses = self.uses_of_members(txn, members, path).await?;
        self.let_go(txn, d.cascade, &dropped, &uses, notices)
            .await?;
        // The views are gone already, those with rows too.
        for s in gone.iter().filter_map(|id| known.sequence_by_id(*id)) {
            self.remove_sequence(txn, s, own).await?;
        }
        for id in gone {
            if known.by_id(id).is_some_and(|t| !t.def.is_materialized()) {
                let table = self.table(txn, id).await?;
                self.drop_one(txn, &table).await?;
            }
        }
        for (name, s) in drop {
            self.forget_schema_comment(txn, s.id).await?;
            self.end_schema(txn, name, s.id)?;
        }
        self.bump(txn).await
    }
}

/// Relation `id`, which goes with its schema; none for a sequence that goes with its table.
fn member(known: &Snapshot, id: u32, path: &[String]) -> Option<Member> {
    let view = known.view_with(id);
    let mut is_view = view.is_some();
    let (schema, what, parts) = if let Some(v) = view {
        let name = view_called(path, v);
        (&v.schema, name.clone(), vec![(id, name)])
    } else if let Some(s) = known.sequence_by_id(id) {
        if s.owner.is_some() {
            return None;
        }
        let name = called(s, path);
        (&s.schema, name.clone(), vec![(id, name)])
    } else {
        let table = known.by_id(id)?;
        let mut names = table.called(path);
        let (_, name) = names.next()?;
        is_view = table.def.is_materialized();
        let owned = known.owned_by(id).map(|s| (s.id, called(s, path)));
        let parts = owned.chain([(id, name.clone())]).chain(names).collect();
        (&table.def.schema, name, parts)
    };
    Some(Member {
        id,
        what,
        is_view,
        of: format!("schema {schema}"),
        parts,
    })
}
