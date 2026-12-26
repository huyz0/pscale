//! The clause an expression is in, for what it may not hold.

/// Where an aggregate may appear, for Postgres's messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Clause {
    Select,
    Where,
    /// The condition of a `COPY FROM`.
    CopyWhere,
    JoinOn,
    /// The condition of a `WHEN` of a `MERGE`.
    MergeWhen,
    Having,
    GroupBy,
    OrderBy,
    Limit,
    Offset,
    Values,
    /// The only row of an `INSERT`'s.
    SingleValues,
    FromFunction,
    Returning,
    UpdateSet,
    InsertTarget,
    Filter,
    /// `PARTITION BY` of a window, its `ORDER BY`, and the distances of its frame.
    WindowPartition,
    WindowOrder,
    WindowRows,
    WindowRange,
    WindowGroups,
    Default,
    /// A `CHECK` constraint.
    Check,
    /// A value given to a prepared statement.
    Execute,
    /// The columns of a unique index and its condition, as `ON CONFLICT` names it.
    IndexExpression,
    IndexPredicate,
    /// The key of an index, as its definition has it.
    Key,
    /// The `USING` of an `ALTER COLUMN ... TYPE`.
    Transform,
    Other,
}

impl Clause {
    /// Whether it is part of a definition, which has no parameters.
    pub(super) fn is_defined(self) -> bool {
        matches!(
            self,
            Clause::Default | Clause::Check | Clause::Key | Clause::Transform
        )
    }

    pub(super) fn aggregate_error(self) -> Option<&'static str> {
        Some(match self {
            Clause::Where => "aggregate functions are not allowed in WHERE",
            Clause::CopyWhere => {
                "aggregate functions are not allowed in COPY FROM WHERE conditions"
            }
            Clause::JoinOn => "aggregate functions are not allowed in JOIN conditions",
            Clause::MergeWhen => "aggregate functions are not allowed in MERGE WHEN conditions",
            Clause::GroupBy => "aggregate functions are not allowed in GROUP BY",
            Clause::Limit => "aggregate functions are not allowed in LIMIT",
            Clause::Offset => "aggregate functions are not allowed in OFFSET",
            Clause::FromFunction => "aggregate functions are not allowed in functions in FROM",
            Clause::Values | Clause::SingleValues => {
                "aggregate functions are not allowed in VALUES"
            }
            Clause::Returning => "aggregate functions are not allowed in RETURNING",
            Clause::UpdateSet => "aggregate functions are not allowed in UPDATE",
            Clause::InsertTarget => "aggregate functions are not allowed in INSERT",
            Clause::Filter => "aggregate functions are not allowed in FILTER",
            Clause::WindowRows => "aggregate functions are not allowed in window ROWS",
            Clause::WindowRange => "aggregate functions are not allowed in window RANGE",
            Clause::WindowGroups => "aggregate functions are not allowed in window GROUPS",
            Clause::Default => "aggregate functions are not allowed in DEFAULT expressions",
            Clause::Check => "aggregate functions are not allowed in check constraints",
            Clause::Execute => "aggregate functions are not allowed in EXECUTE parameters",
            Clause::IndexExpression | Clause::Key => {
                "aggregate functions are not allowed in index expressions"
            }
            Clause::IndexPredicate => "aggregate functions are not allowed in index predicates",
            Clause::Select
            | Clause::Having
            | Clause::OrderBy
            | Clause::WindowPartition
            | Clause::WindowOrder
            | Clause::Other => return None,
            Clause::Transform => "aggregate functions are not allowed in transform expressions",
        })
    }

    /// transformWindowFuncCall's refusal of a window function in this clause.
    pub(super) fn window_error(self) -> Option<&'static str> {
        Some(match self {
            Clause::Where => "window functions are not allowed in WHERE",
            Clause::CopyWhere => "window functions are not allowed in COPY FROM WHERE conditions",
            Clause::JoinOn => "window functions are not allowed in JOIN conditions",
            Clause::MergeWhen => "window functions are not allowed in MERGE WHEN conditions",
            Clause::GroupBy => "window functions are not allowed in GROUP BY",
            Clause::Having => "window functions are not allowed in HAVING",
            Clause::Limit => "window functions are not allowed in LIMIT",
            Clause::Offset => "window functions are not allowed in OFFSET",
            Clause::FromFunction => "window functions are not allowed in functions in FROM",
            Clause::Values | Clause::SingleValues => "window functions are not allowed in VALUES",
            Clause::Returning => "window functions are not allowed in RETURNING",
            Clause::UpdateSet => "window functions are not allowed in UPDATE",
            Clause::InsertTarget => "window functions are not allowed in INSERT",
            Clause::Filter => "window functions are not allowed in FILTER",
            Clause::WindowPartition
            | Clause::WindowOrder
            | Clause::WindowRows
            | Clause::WindowRange
            | Clause::WindowGroups => "window functions are not allowed in window definitions",
            Clause::Default => "window functions are not allowed in DEFAULT expressions",
            Clause::Check => "window functions are not allowed in check constraints",
            Clause::Execute => "window functions are not allowed in EXECUTE parameters",
            Clause::IndexExpression | Clause::Key => {
                "window functions are not allowed in index expressions"
            }
            Clause::IndexPredicate => "window functions are not allowed in index predicates",
            Clause::Transform => "window functions are not allowed in transform expressions",
            Clause::Select | Clause::OrderBy | Clause::Other => return None,
        })
    }

    /// Where `check_srf_call_placement` refuses a function that gives rows.
    pub(super) fn set_error(self) -> Option<&'static str> {
        Some(match self {
            Clause::Where => "WHERE",
            Clause::CopyWhere => "COPY FROM WHERE conditions",
            Clause::JoinOn => "JOIN conditions",
            Clause::MergeWhen => "MERGE WHEN conditions",
            Clause::Having => "HAVING",
            Clause::Limit => "LIMIT",
            Clause::Offset => "OFFSET",
            Clause::Values => "VALUES",
            Clause::Returning => "RETURNING",
            Clause::UpdateSet => "UPDATE",
            Clause::Filter => "FILTER",
            Clause::WindowRows | Clause::WindowRange | Clause::WindowGroups => "window definitions",
            Clause::Default => "DEFAULT expressions",
            Clause::Check => "check constraints",
            Clause::Execute => "EXECUTE parameters",
            Clause::IndexExpression | Clause::Key => "index expressions",
            Clause::IndexPredicate => "index predicates",
            Clause::Transform => "transform expressions",
            Clause::Select
            | Clause::GroupBy
            | Clause::OrderBy
            | Clause::WindowPartition
            | Clause::WindowOrder
            | Clause::InsertTarget
            | Clause::SingleValues
            | Clause::FromFunction
            | Clause::Other => return None,
        })
    }
}
