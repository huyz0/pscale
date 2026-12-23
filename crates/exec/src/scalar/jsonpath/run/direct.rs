//! Parts of a path that lead from one value to at most one other, such as
//! `@.price` or a constant, followed without a sequence for their values.

use super::{Run, Value};
use crate::scalar::jsonpath::{Id, Node, Op};
use crate::types::jsonb::number::short;
use crate::types::jsonb::{Item, Shape, Tag};

/// Where a part of a path leads.
pub(super) enum Direct<'r> {
    One(Value<'r>),
    /// To nothing, which is no error.
    Nothing,
    /// Only [`Run::item`] can tell.
    Unknown,
}

impl<'r> Run<'r, '_, '_> {
    /// The value of a part that is a constant, `$` or `@` and nothing more.
    #[inline(always)]
    fn leaf(&self, node: Node) -> Option<Value<'r>> {
        Some(match node.op {
            Op::Root => self.root,
            Op::Current => self.current,
            Op::Null => Value::of(Item::NULL),
            Op::Bool(b) => Value::of(Item::bool(b)),
            Op::String(s) => Value::string(self.path.bytes(s)),
            Op::Number(tag, s) => Value::Of(tag, self.path.bytes(s)),
            _ => return None,
        })
    }

    /// Where the path from `at` on leads from `v`.
    #[inline(always)]
    pub(super) fn direct(&mut self, at: Id, v: Value<'r>) -> Direct<'r> {
        let node = self.path.node(at);
        match (self.leaf(node), node.next) {
            (Some(leaf), None) => Direct::One(leaf),
            (Some(leaf), Some(next)) => self.follow(next, leaf),
            (None, _) => self.follow(at, v),
        }
    }

    /// The same, where that starts with an accessor.
    fn follow(&mut self, at: Id, mut v: Value<'r>) -> Direct<'r> {
        let path = self.path;
        let (mut at, mut steps) = (Some(at), 0);
        while let Some(id) = at {
            let Node { op, next } = path.node(id);
            steps += 1;
            let found = match op {
                Op::Key(key) => match v.container(Shape::Object) {
                    Some(object) => object.get(path.bytes(key)),
                    None => return Direct::Unknown,
                },
                Op::Index(from, to) => match (self.constant(from, to), v.container(Shape::Array)) {
                    (Some(i), Some(a)) => (i < a.len()).then(|| a.value(i)),
                    _ => return Direct::Unknown,
                },
                _ => return Direct::Unknown,
            };
            v = match found {
                Some(v) => Value::of(v),
                None if self.ignores => return Direct::Nothing,
                None => return Direct::Unknown,
            };
            at = next;
        }
        self.kept.steps = self.kept.steps.saturating_add(steps);
        Direct::One(v)
    }

    /// The subscript that is one whole number written in the path.
    #[inline]
    pub(super) fn constant(&self, from: u32, to: u32) -> Option<usize> {
        let [(id, None)] = self.path.ranges(from, to) else {
            return None;
        };
        match self.path.node(*id) {
            Node {
                op: Op::Number(tag @ Tag::Int, s),
                next: None,
            } => {
                let (i, _) = short(tag, self.path.bytes(s))?;
                // Larger ones are errors.
                i32::try_from(i).ok()?.try_into().ok()
            }
            _ => None,
        }
    }
}
