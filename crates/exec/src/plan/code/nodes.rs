//! Nodes, and what they name.

use super::{Code, Reader, Writer, enum_code, struct_code};
use crate::plan::{IndexRef, JoinKind, KeyBound, KeyPart, PhysicalPlan, SortKey, TableRef};
use crate::row::{Lacked, Short};
use crate::types::Field;

struct_code! {
    Field { name, ty, nullable }
    TableRef { id, name, alias, columns, primary_key, short, heap; scan: 0 }
    IndexRef { id, name, columns, unique }
    KeyBound { values, inclusive }
    SortKey { expr, descending, nulls_first }
}

impl Code for Short {
    fn put(&self, to: &mut Writer<'_>) -> Option<()> {
        let (kept, lacked) = self.parts();
        kept.put(to)?;
        lacked.len().put(to)?;
        lacked.iter().try_for_each(|l| l.put(to))
    }

    fn take(from: &mut Reader<'_>) -> Option<Self> {
        Short::new(usize::take(from)?, Vec::take(from)?).ok()
    }
}

enum_code! {
    Code for Lacked {
        0 => Value(value),
        1 => Null,
        2 => None,
    }
    Code for KeyPart {
        0 => One(value),
        1 => List(values),
        2 => Array(array),
    }
    Code for JoinKind {
        0 => Inner,
        1 => Left,
        2 => Semi,
        3 => Anti,
        4 => NotIn,
        5 => Full,
    }
    Code for PhysicalPlan {
        0 => Values { schema, rows },
        1 => SeqScan { table, projection, filter },
        2 => IndexScan { table, index, lo, hi, not_null, backward, ordered, projection, filter },
        3 => IndexProbe { table, index, key, backward, ordered, projection, filter },
        4 => PkGet { table, key, projection, filter },
        5 => Keyed { input, pins, index, one, only },
        6 => Filter { input, predicate },
        7 => Project { input, exprs },
        8 => Append { inputs, schema },
        9 => HashAggregate { input, group_by, aggs },
        10 => Sort { input, keys },
        11 => First { input, on },
        12 => Limit { input, limit, offset },
        13 => HashJoin { left, right, kind, keys, residual },
        14 => NestedLoopJoin { left, right, kind, predicate },
    }
}
