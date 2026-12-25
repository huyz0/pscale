//! What `ON CONFLICT` does: `show_modifytable_info`.

use pscale_exec::expr::Expr as X;
use pscale_exec::func::quote_ident;
use pscale_exec::plan::{PhysicalPlan as P, TableRef};

use super::expr::{Out, Printer};
use super::node::Node;
use super::tree::Nodes;
use crate::plan::program::OnConflict;

impl Nodes<'_> {
    /// Says what `insert`, into `table`, does with rows in the way.
    pub(super) fn conflict(&self, table: &TableRef, c: &OnConflict, insert: &mut Node) {
        let how = if c.update.is_some() {
            "UPDATE"
        } else {
            "NOTHING"
        };
        insert.set("Conflict Resolution", how.to_string());
        let arbiters = c.arbiters.iter().flatten();
        let names: Vec<String> = arbiters.filter_map(|i| self.arbiter(table, *i)).collect();
        if !names.is_empty() {
            insert.set("Conflict Arbiter Indexes", names);
        }
        let Some(update) = &c.update else {
            return;
        };
        let alias = update.alias.as_ref().unwrap_or(&table.name);
        if let Some(target) = &mut insert.target {
            target.alias.clone_from(alias);
        }
        let Some(test) = test_of(&update.source.root) else {
            return;
        };
        // The row in the way, its number, and the row that was to be inserted.
        let of = |rel: &str| {
            let columns = table.columns.iter();
            columns
                .map(|c| Out::column(rel, &c.name))
                .collect::<Vec<_>>()
        };
        let all = [of(alias), vec![Out::column("", "place")], of("excluded")].concat();
        let print = Printer {
            full: true,
            ..self.printer(&all, false)
        };
        let tests = match test {
            X::And(all) => all,
            test => vec![test],
        };
        insert.set("Conflict Filter", print.all(&tests));
    }

    /// The name of the unique index `id` of `table`, 0 for its primary key.
    fn arbiter(&self, table: &TableRef, id: u32) -> Option<String> {
        let (def, _) = self.tree.shown.tables.get(&table.id)?;
        let name = match id {
            0 => format!("{}_pkey", def.name),
            id => def.indexes.iter().find(|i| i.id == id)?.name.clone(),
        };
        Some(quote_ident(&name))
    }
}

/// The condition on the rows in the way that `p` reads.
fn test_of(p: &P) -> Option<X> {
    match p {
        P::Project { input, .. } => test_of(input),
        P::Filter { predicate, .. } => Some(predicate.clone()),
        P::SeqScan { filter, .. } => filter.clone(),
        _ => None,
    }
}
