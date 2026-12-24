//! Window function calls and their frames.

use pscale_exec::expr::{Exclude, FrameMode};

use super::Expr;
use crate::types::{Oid, SqlType};

/// A call of a window function, or of an aggregate over a window.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowCall {
    /// The `pg_proc` OID.
    pub oid: Oid,
    /// The name.
    pub name: &'static str,
    /// Whether it is an aggregate; without arguments it is `count(*)`.
    pub aggregate: bool,
    /// Its arguments, coerced.
    pub args: Vec<Expr>,
    /// `FILTER (WHERE ...)`.
    pub filter: Option<Expr>,
    /// The result type.
    pub ty: SqlType,
}

impl WindowCall {
    /// Whether an argument or the filter calls a volatile function.
    pub fn is_volatile(&self) -> bool {
        self.exprs().any(Expr::is_volatile)
    }

    /// Whether Postgres computes it over a frame of its own choice (`optimize_window_clauses`).
    pub fn sees_no_frame(&self) -> bool {
        self.numbers() || self.name == "ntile"
    }

    /// Whether its result depends on the frame.
    pub fn reads_frame(&self) -> bool {
        self.aggregate || matches!(self.name, "first_value" | "last_value" | "nth_value")
    }

    /// Whether it computes no null: `count` and those that number rows.
    pub fn never_null(&self) -> bool {
        self.numbers() || self.name == "count"
    }

    /// Whether it gives a row's place among those of its partition, whatever the frame.
    pub fn numbers(&self) -> bool {
        matches!(
            self.name,
            "row_number" | "rank" | "dense_rank" | "percent_rank" | "cume_dist"
        )
    }

    /// The expressions it holds.
    pub fn exprs(&self) -> impl Iterator<Item = &Expr> {
        self.args.iter().chain(&self.filter)
    }

    /// The same, to change.
    pub fn exprs_mut(&mut self) -> impl Iterator<Item = &mut Expr> {
        self.args.iter_mut().chain(&mut self.filter)
    }
}

/// One end of a frame, as the executor's `Bound`.
#[derive(Clone, Debug, PartialEq)]
pub enum FrameBound {
    /// `UNBOUNDED PRECEDING`.
    First,
    /// `x PRECEDING`.
    Preceding(Expr),
    /// `CURRENT ROW`.
    Current,
    /// `x FOLLOWING`.
    Following(Expr),
    /// `UNBOUNDED FOLLOWING`.
    Last,
}

impl FrameBound {
    fn offset(&self) -> Option<&Expr> {
        match self {
            FrameBound::Preceding(e) | FrameBound::Following(e) => Some(e),
            _ => None,
        }
    }

    fn offset_mut(&mut self) -> Option<&mut Expr> {
        match self {
            FrameBound::Preceding(e) | FrameBound::Following(e) => Some(e),
            _ => None,
        }
    }
}

/// The rows of its partition that a row's calls read.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowFrame {
    /// What the ends count.
    pub mode: FrameMode,
    /// The first row.
    pub start: FrameBound,
    /// The last one.
    pub end: FrameBound,
    /// Those left out.
    pub exclude: Exclude,
}

impl Default for WindowFrame {
    /// `RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW`.
    fn default() -> WindowFrame {
        WindowFrame {
            mode: FrameMode::Range,
            start: FrameBound::First,
            end: FrameBound::Current,
            exclude: Exclude::Nothing,
        }
    }
}

impl WindowFrame {
    /// The distances it holds, over no column.
    pub fn exprs(&self) -> impl Iterator<Item = &Expr> {
        self.start.offset().into_iter().chain(self.end.offset())
    }

    /// The same, to change.
    pub fn exprs_mut(&mut self) -> impl Iterator<Item = &mut Expr> {
        let start = self.start.offset_mut();
        start.into_iter().chain(self.end.offset_mut())
    }
}
