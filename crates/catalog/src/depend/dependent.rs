//! What needs a relation, and how messages call it.

use pscale_exec::func::quote_ident;

use super::User;

/// The default or the `CHECK` of a table, or the view or materialized view, that names a relation.
pub(crate) struct Dependent {
    pub(super) table: u32,
    pub(super) part: u32,
    /// How messages call it.
    pub(super) what: String,
    /// The relation, likewise.
    pub(super) of: String,
    /// Whether it is the default of a view's column.
    pub(super) of_view: bool,
    pub(super) kind: User,
}

impl Dependent {
    /// Whether it is a view, or a materialized one.
    pub(crate) fn is_view(&self) -> bool {
        self.kind == User::View
    }

    /// What it is.
    pub(crate) fn what(&self) -> &str {
        &self.what
    }

    /// Orders foreign keys by age, after the rest.
    pub(crate) fn age(&self) -> Option<u32> {
        (self.kind == User::Foreign).then_some(self.part)
    }

    /// A foreign key depends on the columns too, of which `column` goes.
    pub(crate) fn through(&mut self, column: &str) {
        if self.kind == User::Foreign {
            self.of = column.to_string();
        }
    }
}

/// A relation's name in a message: with its schema, unless `path` leads to it.
pub(crate) fn shown(path: &[String], schema: &str, name: &str) -> String {
    match path.iter().any(|s| s == schema) {
        true => quote_ident(name),
        false => format!("{}.{}", quote_ident(schema), quote_ident(name)),
    }
}

/// How messages call index `name`.
pub(crate) fn index_called(path: &[String], schema: &str, name: &str) -> String {
    format!("index {}", shown(path, schema, name))
}
