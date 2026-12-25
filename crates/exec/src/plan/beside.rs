//! What a search asks of the columns that its index has beside its words or vectors.

use super::{KeyPart, TableRef};
use crate::error::Result;
use crate::expr::{BinaryOp, Expr, UnaryOp};
use crate::scalar::eval::{Env, eval_row};
use crate::types::Datum;
use crate::types::array::ArrayRef;

/// A condition on one column that an index has beside, with the values it is compared with: what the plan
/// says of them, or once they are known they themselves, without nulls.
#[derive(Clone, Debug, PartialEq)]
pub struct Beside<V = KeyPart> {
    /// The column, by ordinal in the table.
    pub column: usize,
    /// What its value must be.
    pub test: Test<V>,
}

/// What a column is asked.
#[derive(Clone, Debug, PartialEq)]
pub enum Test<V> {
    /// `=`, `<`, `<=`, `>` or `>=`; there are several values with the first only, and one of them must be
    /// equal. Without a value it holds for no row.
    Is(BinaryOp, V),
    /// `IS NULL`.
    IsNull,
    /// `IS NOT NULL`.
    IsNotNull,
}

impl Beside {
    /// The expressions it reads.
    pub fn exprs(&self) -> &[Expr] {
        match &self.test {
            Test::Is(_, v) => v.exprs(),
            _ => &[],
        }
    }

    /// The same, to be changed.
    pub fn exprs_mut(&mut self) -> &mut [Expr] {
        match &mut self.test {
            Test::Is(_, v) => v.exprs_mut(),
            _ => &mut [],
        }
    }

    /// The condition with its values as they are now.
    pub fn known(&self, env: &Env<'_>) -> Result<Beside<Vec<Datum>>> {
        let test = match &self.test {
            Test::Is(op, part) => Test::Is(*op, part.values(env)?),
            Test::IsNull => Test::IsNull,
            Test::IsNotNull => Test::IsNotNull,
        };
        let column = self.column;
        Ok(Beside { column, test })
    }

    /// It as a condition over the columns of `table`.
    pub fn test(&self, table: &TableRef) -> Expr {
        let c = self.column;
        match &self.test {
            Test::Is(op, KeyPart::One(value)) if *op != BinaryOp::Eq => {
                Expr::Column(c).binary(*op, value.clone())
            }
            Test::Is(_, part) => part.test(table, c),
            Test::IsNull => Expr::Column(c).unary(UnaryOp::IsNull),
            Test::IsNotNull => Expr::Column(c).unary(UnaryOp::IsNotNull),
        }
    }
}

impl KeyPart {
    /// The values that it says, without nulls.
    pub(crate) fn values(&self, env: &Env<'_>) -> Result<Vec<Datum>> {
        let mut values = Vec::with_capacity(self.exprs().len());
        for e in self.exprs() {
            match (self, eval_row(e, &[], env)?) {
                (_, Datum::Null) => {}
                (KeyPart::Array(_), Datum::Array(a)) => {
                    values.extend(ArrayRef::of(&a).datums().filter(|v| !v.is_null()));
                }
                (_, v) => values.push(v),
            }
        }
        Ok(values)
    }
}
