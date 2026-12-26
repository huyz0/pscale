//! Constraints that are looked at when the transaction commits (`SET CONSTRAINTS`, `AfterTriggerFireDeferred`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use pscale_catalog::Table;
use pscale_exec::memory::Reservation;
use pscale_sql::foreign::ForeignKey;
use pscale_sql::utility::TableName;

use super::fire::After;
use crate::error::{Result, fail};
use crate::session::Session;

/// What is left to be done, the last of it first. A savepoint keeps the list as it was, which costs
/// nothing.
#[derive(Clone, Default)]
struct List(Option<Arc<Node>>);

struct Node {
    after: After,
    before: List,
    /// Its part of the session's memory.
    _held: Reservation,
}

impl Drop for List {
    /// One after the other: a long list would need as many calls.
    fn drop(&mut self) {
        let mut next = self.0.take();
        while let Some(mut node) = next.and_then(Arc::into_inner) {
            next = node.before.0.take();
        }
    }
}

/// What a transaction has to look at before it commits, and which constraints wait for that.
#[derive(Clone, Default)]
pub(crate) struct Waits {
    left: List,
    /// `SET CONSTRAINTS ALL`.
    all: Option<bool>,
    /// Those named, by their ids.
    each: Arc<BTreeMap<u32, bool>>,
}

impl Waits {
    pub(crate) fn is_empty(&self) -> bool {
        self.left.0.is_none()
    }

    /// Whether `k` waits for the end of the transaction.
    pub(super) fn has(&self, k: &ForeignKey) -> bool {
        let set = self.each.get(&k.id).copied().or(self.all);
        k.deferrable && set.unwrap_or(k.deferred)
    }

    /// Whether something is left to be done about rows of `table`.
    pub(crate) fn is_about(&self, table: u32) -> bool {
        let mut next = &self.left.0;
        while let Some(node) = next {
            if node.after.table == table {
                return true;
            }
            next = &node.before.0;
        }
        false
    }

    fn add(&mut self, after: After, held: Reservation) {
        let before = std::mem::take(&mut self.left);
        self.left = List(Some(Arc::new(Node {
            after,
            before,
            _held: held,
        })));
    }

    /// Takes all that is left, in the order in which it came.
    fn take(&mut self) -> VecDeque<After> {
        let (mut out, mut list) = (VecDeque::new(), std::mem::take(&mut self.left));
        while let Some(node) = list.0.take() {
            // A savepoint may need it again.
            out.push_front(node.after.clone());
            list = node.before.clone();
        }
        out
    }
}

impl Session {
    /// Leaves `after` to the end of the transaction, or until `SET CONSTRAINTS` asks for it.
    pub(super) fn wait(&mut self, after: After) -> Result<()> {
        if after.is_empty() {
            return Ok(());
        }
        let held = self.hold(size_of::<Node>() + after.bytes())?;
        self.block.waits.add(after, held);
        Ok(())
    }

    /// Before a commit: does what was left to it. If that fails the transaction is rolled back.
    pub(crate) async fn settle(&mut self) -> Result<()> {
        if self.block.waits.is_empty() || self.block.is_failed() {
            return Ok(());
        }
        let left = self.block.waits.take();
        // What a cascade leaves is looked at here too.
        self.block.waits.all = Some(false);
        self.block.waits.each = Arc::default();
        let done = Box::pin(self.fire_all(left)).await;
        if done.is_err() {
            self.end(false, false).await?;
        }
        done
    }

    /// `SET CONSTRAINTS`.
    pub(crate) async fn set_constraints(&mut self, names: &[TableName], wait: bool) -> Result<()> {
        if names.is_empty() {
            self.block.waits.all = Some(wait);
            self.block.waits.each = Arc::default();
        } else {
            let mut ids = Vec::new();
            for name in names {
                ids.extend(self.constraints(name, wait).await?);
            }
            let each = Arc::make_mut(&mut self.block.waits.each);
            each.extend(ids.into_iter().map(|id| (id, wait)));
        }
        if wait {
            return Ok(());
        }
        let left = self.block.waits.take();
        Box::pin(self.fire_all(left)).await
    }

    /// The deferrable constraints called `name` in the first schema of the path that has any
    /// (`AfterTriggerSetState`).
    async fn constraints(&mut self, name: &TableName, wait: bool) -> Result<Vec<u32>> {
        let seen = self.see().await?;
        let path = match &name.schema {
            Some(s) => std::slice::from_ref(s),
            None => &self.gucs.get().bind.search_path[..],
        };
        if let Some(s) = &name.schema
            && !seen.catalog.has_schema(s)
        {
            return fail(b"3F000", format!("schema \"{s}\" does not exist"));
        }
        for schema in path {
            let mut found = false;
            let mut ids = Vec::new();
            for t in seen.catalog.tables().filter(|t| t.def.schema == *schema) {
                let k = t.foreign.iter().find(|k| k.name == name.name);
                found |= t.has_constraint(&name.name);
                match k.filter(|k| k.deferrable) {
                    Some(k) => ids.push(k.id),
                    None if wait && t.has_constraint(&name.name) => {
                        let e = format!("constraint \"{}\" is not deferrable", name.name);
                        return fail(b"42809", e);
                    }
                    None => {}
                }
            }
            if found {
                return Ok(ids);
            }
        }
        fail(
            b"42704",
            format!("constraint \"{}\" does not exist", name.name),
        )
    }

    /// `CheckTableNotInUse`: what is left to be done about a table's rows needs them as they are. So does
    /// the other side of a foreign key that is `gone`.
    pub(crate) async fn not_waited_for(
        &mut self,
        names: &[TableName],
        what: &str,
        gone: &[&str],
    ) -> Result<()> {
        if self.block.waits.is_empty() {
            return Ok(());
        }
        let seen = self.see().await?;
        let path = &self.gucs.get().bind.search_path;
        let used = |t: &Table| match self.block.waits.is_about(t.def.id) {
            true => fail(
                b"55006",
                format!(
                    "cannot {what} \"{}\" because it has pending trigger events",
                    t.def.name
                ),
            ),
            false => Ok(()),
        };
        for name in names {
            let schemas = name.schema.as_ref().map_or(&path[..], std::slice::from_ref);
            let mut found = schemas.iter();
            let table = found.find_map(|s| seen.catalog.relation(s, &name.name));
            let Some(t) = table.and_then(|r| seen.catalog.table_of(r)) else {
                continue;
            };
            used(t)?;
            for k in t.foreign.iter().filter(|k| gone.contains(&&*k.name)) {
                if let Some(of) = seen.catalog.by_id(k.of) {
                    used(of)?;
                }
            }
        }
        Ok(())
    }
}

/// The keys that some of [`After`] is about.
pub(super) type Only = Option<Arc<BTreeSet<u32>>>;
