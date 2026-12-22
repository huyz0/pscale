//! The clause an expression is in, for what it may not hold.

/// Where an aggregate may appear, for Postgres's messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Clause {
    Select,
    Where,
    JoinOn,
    Having,
    GroupBy,
    OrderBy,
    Limit,
    Offset,
    Values,
    Returning,
    UpdateSet,
    InsertTarget,
    Filter,
    Default,
    Other,
}

impl Clause {
    pub(super) fn aggregate_error(self) -> Option<&'static str> {
        Some(match self {
            Clause::Where => "aggregate functions are not allowed in WHERE",
            Clause::JoinOn => "aggregate functions are not allowed in JOIN conditions",
            Clause::GroupBy => "aggregate functions are not allowed in GROUP BY",
            Clause::Limit => "aggregate functions are not allowed in LIMIT",
            Clause::Offset => "aggregate functions are not allowed in OFFSET",
            Clause::Values => "aggregate functions are not allowed in VALUES",
            Clause::Returning => "aggregate functions are not allowed in RETURNING",
            Clause::UpdateSet => "aggregate functions are not allowed in UPDATE",
            Clause::InsertTarget => "aggregate functions are not allowed in INSERT",
            Clause::Filter => "aggregate functions are not allowed in FILTER",
            Clause::Default => "aggregate functions are not allowed in DEFAULT expressions",
            Clause::Select | Clause::Having | Clause::OrderBy | Clause::Other => return None,
        })
    }

    /// transformWindowFuncCall's refusal of a window function in this clause.
    pub(super) fn window_error(self) -> Option<&'static str> {
        Some(match self {
            Clause::Where => "window functions are not allowed in WHERE",
            Clause::JoinOn => "window functions are not allowed in JOIN conditions",
            Clause::GroupBy => "window functions are not allowed in GROUP BY",
            Clause::Having => "window functions are not allowed in HAVING",
            Clause::Limit => "window functions are not allowed in LIMIT",
            Clause::Offset => "window functions are not allowed in OFFSET",
            Clause::Values => "window functions are not allowed in VALUES",
            Clause::Returning => "window functions are not allowed in RETURNING",
            Clause::UpdateSet => "window functions are not allowed in UPDATE",
            Clause::InsertTarget => "window functions are not allowed in INSERT",
            Clause::Filter => "window functions are not allowed in FILTER",
            Clause::Default => "window functions are not allowed in DEFAULT expressions",
            Clause::Select | Clause::OrderBy | Clause::Other => return None,
        })
    }
}
