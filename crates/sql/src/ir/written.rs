//! How the text wrote what is bound: the printer of expressions asks, and what tells an interval
//! literal from two casts.

use std::sync::Arc;

use super::Expr;

/// How the text wrote a call, a cast or a `CASE`.
#[derive(Clone, Debug, Default)]
pub enum Form {
    /// In the plain way: `f(a)`, `CASE WHEN`, and a cast that the text does not name.
    #[default]
    Plain,
    /// A cast that the text asks for.
    Explicit,
    /// A cast by a call of its type's name, this one: `int8(a)`.
    Called(&'static str),
    /// A call with names, or without some arguments: the place among the function's own of each
    /// argument given, and how many of them come before the first that has a name.
    Given(Arc<[usize]>, usize),
    /// A call in words of its own, as `EXTRACT(year FROM a)`.
    Words,
    /// `a['x']` of a `jsonb`.
    Subscript,
    /// `CASE a WHEN 1`.
    Simple,
    /// `a COLLATE "C"`, which is a call of no function: only an expression that is written back has
    /// it.
    Collated(&'static str),
    /// `tableoid` of the table that has the column which is its argument: likewise.
    TableOid,
    /// A keyword that stands for a value, as `CURRENT_DATE`.
    Keyword(&'static str),
}

/// Two expressions that differ only in how they were written are equal, as `equal()` has it.
impl PartialEq for Form {
    fn eq(&self, _: &Form) -> bool {
        true
    }
}

impl Expr {
    /// The expression, written in another form if it is a call or a cast.
    pub(crate) fn written(mut self, as_form: Form) -> Expr {
        if let Expr::Cast { form, .. } | Expr::Func { form, .. } = &mut self {
            *form = as_form;
        }
        self
    }
}
