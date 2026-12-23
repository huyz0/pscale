//! What is kept of a path that is read, and the checks that Postgres makes
//! where it does so (`flattenJsonPathParseItem`).

use super::print::print;
use super::{Id, Node, Op, Path};
use crate::error::{ExecError, Result, SqlState};
use crate::func::kernel::Out;

impl Path {
    /// `jsonpath_in`: reads a text and appends what is kept of it: the path
    /// as it is printed or, where Postgres prints another one than was
    /// given, a blank and the text.
    pub(crate) fn accept(&mut self, text: &[u8], out: &mut Out<'_>) -> Result<()> {
        self.parse(text, true, out.budget())?;
        let mut told = !matches!(
            self.node(self.first),
            Node {
                op: Op::Not(_) | Op::IsUnknown(_) | Op::Exists(_),
                next: Some(_),
            }
        );
        self.placed(self.first, false, false, &mut told)?;
        if told {
            return print(self, out);
        }
        out.byte(b' ')?;
        out.put(text)
    }

    /// Refuses `@` outside a filter and `last` outside a subscript, and
    /// finds out whether what is printed tells all of the path: `(1 + 2).a`
    /// is without its parentheses in some places.
    fn placed(&self, first: Id, filtered: bool, subscript: bool, told: &mut bool) -> Result<()> {
        let mut at = Some(first);
        while let Some(id) = at {
            let Node { op, next } = self.node(id);
            let mut inside = |id| {
                *told &= !self.is_open(id);
                self.placed(id, filtered, subscript, told)
            };
            let refuse = |message| Err(ExecError::new(SqlState::SyntaxError, message));
            match op {
                Op::Current if !filtered => {
                    return refuse("@ is not allowed in root expressions");
                }
                Op::Last if !subscript => {
                    return refuse("LAST is allowed only in array subscripts");
                }
                Op::And(a, b)
                | Op::Or(a, b)
                | Op::Compare(_, a, b)
                | Op::StartsWith(a, b)
                | Op::Arith(_, a, b) => {
                    inside(a)?;
                    inside(b)?;
                }
                Op::Not(a)
                | Op::IsUnknown(a)
                | Op::Exists(a)
                | Op::LikeRegex(a, ..)
                | Op::Plus(a)
                | Op::Minus(a) => inside(a)?,
                Op::Filter(a) => {
                    *told &= !self.is_open(a);
                    self.placed(a, true, subscript, told)?;
                }
                Op::Index(from, to) => {
                    for (from, to) in self.ranges(from, to) {
                        for id in [Some(*from), *to].into_iter().flatten() {
                            *told &= !self.is_open(id);
                            self.placed(id, filtered, true, told)?;
                        }
                    }
                }
                _ => {}
            }
            at = next;
        }
        Ok(())
    }

    /// Whether it is an operation with an accessor behind it.
    fn is_open(&self, id: Id) -> bool {
        let Node { op, next } = self.node(id);
        let operation = matches!(
            op,
            Op::And(..)
                | Op::Or(..)
                | Op::Not(_)
                | Op::IsUnknown(_)
                | Op::Exists(_)
                | Op::Compare(..)
                | Op::StartsWith(..)
                | Op::LikeRegex(..)
                | Op::Arith(..)
                | Op::Plus(_)
                | Op::Minus(_)
        );
        operation && next.is_some()
    }
}
