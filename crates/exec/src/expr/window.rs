//! Window functions and the frames of rows that they read.

use super::typing::{expect_bool, mismatch};
use super::{AggExpr, AggFunc, Expr};
use crate::error::Result;
use crate::types::{Field, SqlType, TypeKind};

/// A function of a row's place among the rows of its partition.
#[derive(Clone, Debug, PartialEq)]
pub enum WindowFunc {
    /// `row_number()`.
    RowNumber,
    /// `rank()`: one more than the rows before its peers.
    Rank,
    /// `dense_rank()`: which group of peers it is in.
    DenseRank,
    /// `percent_rank()`.
    PercentRank,
    /// `cume_dist()`.
    CumeDist,
    /// `ntile(n)`.
    Ntile(Expr),
    /// `lag` and `lead`: the value in a row some rows away.
    Shift {
        /// `lead`: of a row that comes after.
        ahead: bool,
        /// The value.
        value: Expr,
        /// How many rows away, 1 if it does not say.
        by: Option<Expr>,
        /// What it gives where there is no such row, null if it does not say.
        or: Option<Expr>,
    },
    /// `first_value(x)`, of the frame.
    First(Expr),
    /// `last_value(x)`, of the frame.
    Last(Expr),
    /// `nth_value(x, n)`, of the frame.
    Nth(Expr, Expr),
    /// An aggregate over the frame. It has no `DISTINCT` or `ORDER BY`.
    Agg(AggExpr),
}

impl WindowFunc {
    /// The expressions it holds, over the input's columns.
    pub fn exprs(&self) -> Vec<&Expr> {
        match self {
            WindowFunc::RowNumber
            | WindowFunc::Rank
            | WindowFunc::DenseRank
            | WindowFunc::PercentRank
            | WindowFunc::CumeDist => Vec::new(),
            WindowFunc::Ntile(e) | WindowFunc::First(e) | WindowFunc::Last(e) => vec![e],
            WindowFunc::Nth(e, n) => vec![e, n],
            WindowFunc::Shift { value, by, or, .. } => {
                std::iter::once(value).chain(by).chain(or).collect()
            }
            WindowFunc::Agg(a) => a.exprs().collect(),
        }
    }

    /// The same, to change.
    pub fn exprs_mut(&mut self) -> Vec<&mut Expr> {
        match self {
            WindowFunc::RowNumber
            | WindowFunc::Rank
            | WindowFunc::DenseRank
            | WindowFunc::PercentRank
            | WindowFunc::CumeDist => Vec::new(),
            WindowFunc::Ntile(e) | WindowFunc::First(e) | WindowFunc::Last(e) => vec![e],
            WindowFunc::Nth(e, n) => vec![e, n],
            WindowFunc::Shift { value, by, or, .. } => {
                std::iter::once(value).chain(by).chain(or).collect()
            }
            WindowFunc::Agg(a) => a.exprs_mut().collect(),
        }
    }

    /// Its result's type.
    pub fn ty(&self, input: &[Field]) -> Result<SqlType> {
        let int4 = |e: &Expr| match e.ty(input)? {
            t if t.kind == TypeKind::Int4 => Ok(()),
            t => Err(mismatch(format!("a count of rows of type {t}"))),
        };
        Ok(match self {
            WindowFunc::RowNumber | WindowFunc::Rank | WindowFunc::DenseRank => SqlType::INT8,
            WindowFunc::PercentRank | WindowFunc::CumeDist => SqlType::FLOAT8,
            WindowFunc::Ntile(n) => {
                int4(n)?;
                SqlType::INT4
            }
            // No function's result has its argument's modifier.
            WindowFunc::First(e) | WindowFunc::Last(e) => SqlType::of(e.ty(input)?.kind),
            WindowFunc::Nth(e, n) => {
                int4(n)?;
                SqlType::of(e.ty(input)?.kind)
            }
            WindowFunc::Shift { value, by, or, .. } => {
                by.iter().try_for_each(int4)?;
                let ty = value.ty(input)?;
                if let Some(e) = or {
                    let other = e.ty(input)?;
                    if !other.same_kind(ty) {
                        return Err(mismatch(format!("{other} in the place of {ty}")));
                    }
                }
                SqlType::of(ty.kind)
            }
            WindowFunc::Agg(a) => {
                if a.distinct || !a.order.is_empty() || matches!(a.func, AggFunc::Ordered(_)) {
                    return Err(mismatch(format!("{:?} over a window", a.func)));
                }
                a.filter
                    .iter()
                    .try_for_each(|f| expect_bool(f.ty(input)?))?;
                a.ty(input)?
            }
        })
    }

    /// Whether the result may be null.
    pub fn nullable(&self) -> bool {
        match self {
            WindowFunc::Agg(a) => a.nullable(),
            _ => !self.exprs().is_empty(),
        }
    }
}

/// What a frame's ends count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FrameMode {
    /// Rows.
    Rows,
    /// The distance between values of the one key that orders the rows.
    Range,
    /// Groups of peers, rows that the order does not tell apart.
    Groups,
}

/// One end of a frame.
#[derive(Clone, Debug, PartialEq)]
pub enum Bound {
    /// `UNBOUNDED PRECEDING`.
    First,
    /// `x PRECEDING`, over no column.
    Preceding(Expr),
    /// `CURRENT ROW`; with its peers, unless rows are counted.
    Current,
    /// `x FOLLOWING`, over no column.
    Following(Expr),
    /// `UNBOUNDED FOLLOWING`.
    Last,
}

impl Bound {
    /// The distance it holds.
    pub fn offset(&self) -> Option<&Expr> {
        match self {
            Bound::Preceding(e) | Bound::Following(e) => Some(e),
            _ => None,
        }
    }

    fn offset_mut(&mut self) -> Option<&mut Expr> {
        match self {
            Bound::Preceding(e) | Bound::Following(e) => Some(e),
            _ => None,
        }
    }
}

/// The rows that a frame leaves out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Exclude {
    /// None.
    Nothing,
    /// The row itself.
    Row,
    /// The row and its peers.
    Group,
    /// Its peers, not itself.
    Ties,
}

/// The rows of its partition that a row's functions read.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    /// What the ends count.
    pub mode: FrameMode,
    /// The first row.
    pub start: Bound,
    /// The last one.
    pub end: Bound,
    /// Those left out.
    pub exclude: Exclude,
}

impl Default for Frame {
    /// `RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW`.
    fn default() -> Frame {
        Frame {
            mode: FrameMode::Range,
            start: Bound::First,
            end: Bound::Current,
            exclude: Exclude::Nothing,
        }
    }
}

impl Frame {
    /// The distances it holds.
    pub fn exprs(&self) -> impl Iterator<Item = &Expr> {
        self.start.offset().into_iter().chain(self.end.offset())
    }

    /// The same, to change.
    pub fn exprs_mut(&mut self) -> impl Iterator<Item = &mut Expr> {
        let (start, end) = (&mut self.start, &mut self.end);
        start.offset_mut().into_iter().chain(end.offset_mut())
    }
}
