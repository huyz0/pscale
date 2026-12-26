//! The names that a query level brings.

use pg_query::protobuf::Node;

use super::record::Whole;
use super::with::WithItem;
use crate::ir::ColId;
use crate::types::SqlType;

/// A column a name can resolve to.
#[derive(Clone, Debug)]
pub(crate) struct ScopeCol {
    pub name: std::sync::Arc<str>,
    pub id: ColId,
    pub ty: SqlType,
}

/// A range-table entry as a namespace item: what `alias.col` and `col` can reach.
#[derive(Clone, Debug)]
pub(crate) struct Item {
    /// The name it is reached by: its alias, else the table's name; `None` for an unaliased
    /// join.
    pub name: Option<String>,
    /// The table's or `WITH` query's own name when the item is one, whatever its alias.
    pub table: Option<String>,
    /// The table's schema when the item is a table without an alias: only such an item is
    /// reached by a `schema.table.column` reference (scanNameSpaceForRelid).
    pub schema: Option<String>,
    /// The table's schema when the item is a table, aliased or not.
    pub table_schema: Option<String>,
    /// Its columns.
    pub cols: Vec<ScopeCol>,
    /// Reachable as `name.col`.
    pub rel_visible: bool,
    /// Its columns reachable unqualified.
    pub cols_visible: bool,
    /// A function that gives one value: its column is what the item's name alone stands for.
    pub scalar: bool,
    /// A join's own entry, which the column hints skip as Postgres skips `RTE_JOIN`.
    pub join: bool,
    /// What tells of its rows as values.
    pub whole: Whole,
}

/// One query level's names and aggregates.
#[derive(Debug, Default)]
pub(crate) struct Scope {
    pub items: Vec<Item>,
    pub aggs: Vec<crate::ir::AggCall>,
    /// The direct arguments of those of `aggs` that have some, as written.
    pub directs: Vec<(usize, Vec<Node>)>,
    /// Its windows and the functions called over them.
    pub windows: super::window::Windows,
    /// Set while binding an aggregate's arguments, to refuse nesting.
    pub in_agg: bool,
    /// Whether any expression of this level read a column of an outer level.
    pub outer_ref: bool,
    /// FROM items bound so far but not yet visible, for errorMissingRTE's search.
    /// Each with whether a LATERAL could reach it (`p_lateral_only && p_lateral_ok`).
    pub hidden: Vec<(Item, bool)>,
    /// The table that an `UPDATE` or a `DELETE` writes, while its other tables are bound.
    pub target: Vec<Item>,
    /// Items a LATERAL reference may not reach: the left side of a RIGHT or FULL join
    /// (check_lateral_ref_ok), and, with `true`, the target of an `UPDATE` or `DELETE`.
    pub blocked: Vec<(Item, bool)>,
    /// The queries of its `WITH`.
    pub with: Vec<WithItem>,
    /// The same as they were drawn, if they are.
    pub drawn: Vec<super::drawn::With>,
    /// The names of those that come later than the one being bound.
    pub later: Vec<String>,
    /// What the locks of the queries around it, and its own, see of it.
    pub level: super::locks::Level,
    /// Whether its `FROM` has the last step's rows of the recursion that it is the step of.
    pub reads_step: bool,
}

/// The columns an item list shows unqualified, in order.
pub(super) fn visible_cols(items: &[Item]) -> Vec<ScopeCol> {
    items
        .iter()
        .filter(|i| i.cols_visible)
        .flat_map(|i| i.cols.iter().cloned())
        .collect()
}
