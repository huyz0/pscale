//! Values that go by a number which itself goes by whether a column is null, as those of a `MERGE` whose
//! `WHEN`s have no conditions: they can ask for the null themselves, in one projection.

use pscale_exec::expr::{BinaryOp, Expr as X, UnaryOp};
use pscale_exec::plan::PhysicalPlan as P;
use pscale_exec::types::Datum;

use super::generic;

/// A number that is one where a column is null and another where it is not. An `int4`, two of which are
/// the same value only if they are equal in SQL.
struct Choice {
    /// The number's own column.
    at: usize,
    column: usize,
    null: i32,
    not_null: i32,
}

impl Choice {
    /// That of the projection `inner`, if all its others are columns.
    fn of(inner: &[(X, String)]) -> Option<Choice> {
        let mut computed = (inner.iter().enumerate()).filter(|(_, (e, _))| !is_column(e));
        let (at, (e, _)) = computed.next()?;
        let X::Case {
            operand: None,
            whens,
            otherwise: Some(otherwise),
        } = e
        else {
            return None;
        };
        let [(X::Unary { op, arg }, X::Literal { value: null, .. })] = &whens[..] else {
            return None;
        };
        let (UnaryOp::IsNull, X::Column(column), X::Literal { value, .. }) =
            (op, &**arg, &**otherwise)
        else {
            return None;
        };
        let (Datum::Int4(null), Datum::Int4(not_null)) = (null, value) else {
            return None;
        };
        (null != not_null && computed.next().is_none()).then_some(Choice {
            at,
            column: *column,
            null: *null,
            not_null: *not_null,
        })
    }

    /// Has `e` read what the projection `inner` reads: a comparison with the number becomes the test for
    /// null. Says whether the number is read in no other way.
    fn put(&self, e: &mut X, inner: &[(X, String)]) -> bool {
        if let X::Column(i) = e {
            let own = inner[*i].0.clone();
            *e = own;
            return is_column(e);
        }
        if let X::Binary {
            op: BinaryOp::Eq,
            left,
            right,
        } = e
            && **left == X::Column(self.at)
            && let X::Literal {
                value: Datum::Int4(value),
                ..
            } = &**right
        {
            let op = match () {
                () if *value == self.null => UnaryOp::IsNull,
                () if *value == self.not_null => UnaryOp::IsNotNull,
                () => return false,
            };
            *e = X::Column(self.column).unary(op);
            return true;
        }
        let mut all = true;
        generic::children_mut(e, &mut |c| all &= self.put(c, inner));
        all
    }
}

fn is_column(e: &X) -> bool {
    matches!(e, X::Column(_))
}

/// `exprs` over `p`: as one projection, if `p` is one whose only computed value is such a number.
pub(super) fn over(p: Box<P>, exprs: Vec<(X, String)>) -> P {
    if let P::Project {
        input,
        exprs: inner,
    } = &*p
        && let Some(choice) = Choice::of(inner)
    {
        let mut of_input = exprs.clone();
        // The number itself may stand in the list.
        let as_one = of_input.iter_mut().all(|(e, _)| {
            let bare = is_column(e);
            choice.put(e, inner) || bare
        });
        if as_one {
            return P::Project {
                input: input.clone(),
                exprs: of_input,
            };
        }
    }
    P::Project { input: p, exprs }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::PlanSettings;
    use crate::plan::tests::root;
    use pscale_exec::types::{Numeric, SqlType};

    fn number(value: Datum) -> X {
        X::Literal {
            value,
            ty: SqlType::INT4,
        }
    }

    fn case(when: X, then: X, otherwise: X) -> X {
        X::Case {
            operand: None,
            whens: vec![(when, then)],
            otherwise: Some(Box::new(otherwise)),
        }
    }

    /// The rows (a, number, b), where the number is `null` where b is null, else `not_null`.
    fn numbered(null: Datum, not_null: Datum) -> Box<P> {
        let is_null = X::Column(1).unary(UnaryOp::IsNull);
        let number = case(is_null, number(null), number(not_null));
        let exprs = [X::Column(0), number, X::Column(1)];
        Box::new(P::Project {
            input: Box::new(root("select a, b from t", PlanSettings::default()).unwrap()),
            exprs: exprs.map(|e| (e, String::new())).to_vec(),
        })
    }

    fn is(value: i32) -> X {
        X::Column(1).binary(BinaryOp::Eq, number(Datum::Int4(value)))
    }

    /// The expressions of `e` over those rows, if they are read from the input itself.
    fn as_one(p: Box<P>, exprs: Vec<X>) -> Option<Vec<X>> {
        let exprs = exprs.into_iter().map(|e| (e, String::new())).collect();
        let P::Project { input, exprs } = over(p.clone(), exprs) else {
            unreachable!("a projection")
        };
        (input != p).then(|| exprs.into_iter().map(|(e, _)| e).collect())
    }

    #[test]
    fn values_that_go_by_a_null_ask_for_it_themselves() {
        let (one, zero) = (Datum::Int4(1), Datum::Int4(0));
        let rows = || numbered(one.clone(), zero.clone());
        let null = |op| X::Column(1).unary(op);
        // The columns move with it, and the number itself may be asked for.
        let got = as_one(rows(), vec![X::Column(1), case(is(1), X::Column(2), is(0))]).unwrap();
        let whole = case(
            null(UnaryOp::IsNull),
            number(one.clone()),
            number(zero.clone()),
        );
        let by_null = case(
            null(UnaryOp::IsNull),
            X::Column(1),
            null(UnaryOp::IsNotNull),
        );
        assert_eq!(got, [whole, by_null]);
        // A number that no row has, and other uses of the number.
        assert_eq!(as_one(rows(), vec![is(2)]), None);
        let sum = X::Column(1).binary(BinaryOp::Add, number(one.clone()));
        assert_eq!(as_one(rows(), vec![sum]), None);
        // Where the number may be null, or is always the same, the test for null says another thing.
        for (null, not_null) in [(&one, &Datum::Null), (&Datum::Null, &one), (&one, &one)] {
            let rows = numbered(null.clone(), not_null.clone());
            assert_eq!(as_one(rows, vec![is(1)]), None);
        }
        // Values of other types may be equal and yet not the same.
        let numeric = |mantissa, scale| Datum::Numeric(Numeric { mantissa, scale });
        let of_numeric = numbered(numeric(10, 1), numeric(100, 2));
        let is_one = X::Column(1).binary(BinaryOp::Eq, number(numeric(10, 1)));
        assert_eq!(as_one(of_numeric, vec![is_one]), None);
        // Something else is computed below.
        let mut two = rows();
        if let P::Project { exprs, .. } = &mut *two {
            exprs.push((X::Column(0).unary(UnaryOp::Neg), String::new()));
        }
        assert_eq!(as_one(two, vec![is(1)]), None);
    }
}
