//! The code of a plan that another node runs a copy of (decision OQ-108): of the nodes, expressions and types
//! listed here, each with a number of its own. What is not listed has none, and a plan with it stays where
//! it is. Names are left out: nothing that runs shows them.
//!
//! A number is never given to something else. A change of what is listed is a new [`VERSION`].

mod nodes;
mod session;
#[cfg(test)]
mod tests;
mod values;

use super::{PhysicalPlan, TableRef};
use crate::types::Datum;

/// Which code this is: nodes run different versions of the server while a cell is upgraded.
pub const VERSION: u32 = 1;

/// The deepest that nodes and expressions may be inside each other. The planner allows more to the
/// executor's own plans, which begin on a stack that is known.
const DEEPEST: u32 = 200;

/// What stands for a parameter or an init value in the code.
pub trait Constants {
    /// `$n`, from 1.
    fn param(&self, index: u32) -> Option<Datum>;

    /// The init value at `index`, if it is a value.
    fn init(&self, index: usize) -> Option<Datum>;
}

/// For a plan that is only to be known to have a code.
pub struct Unknown;

impl Constants for Unknown {
    fn param(&self, _: u32) -> Option<Datum> {
        Some(Datum::Null)
    }

    fn init(&self, _: usize) -> Option<Datum> {
        Some(Datum::Null)
    }
}

/// Appends the code of `plan` to `out`; false if it has none, and `out` is of no use then.
pub fn encode(plan: &PhysicalPlan, with: &dyn Constants, out: &mut Vec<u8>) -> bool {
    let mut to = Writer { out, with, deep: 0 };
    session::is_free(plan) && plan.put(&mut to).is_some()
}

/// Takes a plan off the front of `bytes`. None if it is none; one that is may still make no sense, which
/// whoever runs it finds out as with any other ([`crate::ops::Run::new`]).
pub fn decode(bytes: &mut &[u8]) -> Option<PhysicalPlan> {
    let mut from = Reader {
        left: bytes,
        deep: 0,
    };
    let plan = PhysicalPlan::take(&mut from)?;
    *bytes = from.left;
    Some(plan)
}

/// The same for a table, which whoever reads the plan's rows needs to know more of.
pub fn encode_table(table: &TableRef, out: &mut Vec<u8>) {
    let mut to = Writer {
        out,
        with: &Unknown,
        deep: 0,
    };
    // Every table has one.
    let _ = table.put(&mut to);
}

/// Takes a table off the front of `bytes`.
pub fn decode_table(bytes: &mut &[u8]) -> Option<TableRef> {
    let mut from = Reader {
        left: bytes,
        deep: 0,
    };
    let table = TableRef::take(&mut from)?;
    *bytes = from.left;
    Some(table)
}

/// A scan of a table within a plan.
pub struct Scan<'p> {
    /// The table.
    pub table: &'p TableRef,
    /// The node that reads it.
    pub plan: &'p PhysicalPlan,
}

/// The scans of a plan that has a code.
pub fn scans(plan: &PhysicalPlan) -> Vec<Scan<'_>> {
    let own = match plan {
        PhysicalPlan::SeqScan { table, .. }
        | PhysicalPlan::IndexScan { table, .. }
        | PhysicalPlan::IndexProbe { table, .. }
        | PhysicalPlan::PkGet { table, .. } => Some(Scan { table, plan }),
        _ => None,
    };
    let below = plan.children().into_iter().flat_map(scans);
    own.into_iter().chain(below).collect()
}

/// Where a code is written.
struct Writer<'a> {
    out: &'a mut Vec<u8>,
    with: &'a dyn Constants,
    deep: u32,
}

/// Where one is read.
struct Reader<'a> {
    left: &'a [u8],
    deep: u32,
}

fn deeper(than: u32) -> Option<u32> {
    (than < DEEPEST).then_some(than + 1)
}

impl<'a> Reader<'a> {
    fn some(&mut self, n: usize) -> Option<&'a [u8]> {
        let (some, left) = self.left.split_at_checked(n)?;
        self.left = left;
        Some(some)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.some(N)?.try_into().ok()
    }
}

/// What has a code.
trait Code: Sized {
    /// None if this one has none.
    fn put(&self, to: &mut Writer<'_>) -> Option<()>;

    fn take(from: &mut Reader<'_>) -> Option<Self>;
}

/// The code of a struct: that of its fields. One after a `;` is not sent: it is what is said here.
macro_rules! struct_code {
    ($($name:ident { $($field:ident),* $(; $own:ident: $is:expr)? })*) => {$(
        impl Code for $name {
            fn put(&self, to: &mut Writer<'_>) -> Option<()> {
                let $name { $($field,)* $($own: _)? } = self;
                $(Code::put($field, to)?;)*
                Some(())
            }

            fn take(from: &mut Reader<'_>) -> Option<Self> {
                $(let $field = Code::take(from)?;)*
                Some($name { $($field,)* $($own: $is)? })
            }
        }
    )*};
}

/// The same, of an enum some of whose variants are written as others.
trait Variants: Sized {
    fn put(&self, to: &mut Writer<'_>) -> Option<()>;

    fn take(from: &mut Reader<'_>) -> Option<Self>;
}

/// The code of an enum, as one of the two traits: the variant's number and its fields. A variant without a
/// number has none.
macro_rules! enum_code {
    ($($as:ident for $name:ident { $($n:literal => $v:ident $(($($p:ident),*))? $({$($f:ident),*})?,)* })*) => {$(
        impl $as for $name {
            fn put(&self, to: &mut Writer<'_>) -> Option<()> {
                to.deep = $crate::plan::code::deeper(to.deep)?;
                match self {
                    $($name::$v $(($($p),*))? $({$($f),*})? => {
                        to.out.push($n);
                        $($(Code::put($p, to)?;)*)?
                        $($(Code::put($f, to)?;)*)?
                    })*
                    #[allow(unreachable_patterns)]
                    _ => return None,
                }
                to.deep -= 1;
                Some(())
            }

            fn take(from: &mut Reader<'_>) -> Option<Self> {
                from.deep = $crate::plan::code::deeper(from.deep)?;
                let one = match u8::take(from)? {
                    $($n => {
                        $($(let $p = Code::take(from)?;)*)?
                        $($(let $f = Code::take(from)?;)*)?
                        $name::$v $(($($p),*))? $({$($f),*})?
                    })*
                    _ => return None,
                };
                from.deep -= 1;
                Some(one)
            }
        }
    )*};
}

use {enum_code, struct_code};

impl Code for u8 {
    fn put(&self, to: &mut Writer<'_>) -> Option<()> {
        to.out.push(*self);
        Some(())
    }

    fn take(from: &mut Reader<'_>) -> Option<Self> {
        Some(from.array::<1>()?[0])
    }
}

impl Code for bool {
    fn put(&self, to: &mut Writer<'_>) -> Option<()> {
        u8::from(*self).put(to)
    }

    fn take(from: &mut Reader<'_>) -> Option<Self> {
        match u8::take(from)? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

/// Numbers that are mostly small: seven bits a byte, the lowest first.
impl Code for u64 {
    fn put(&self, to: &mut Writer<'_>) -> Option<()> {
        let mut n = *self;
        while n > 0x7f {
            to.out.push(n as u8 | 0x80);
            n >>= 7;
        }
        to.out.push(n as u8);
        Some(())
    }

    fn take(from: &mut Reader<'_>) -> Option<Self> {
        let mut n = 0;
        for shift in (0..64).step_by(7) {
            let b = u8::take(from)?;
            let part = u64::from(b & 0x7f);
            n |= part << shift;
            if b & 0x80 == 0 {
                return ((part << shift) >> shift == part).then_some(n);
            }
        }
        None
    }
}

macro_rules! number_code {
    ($($number:ty)*) => {$(
        impl Code for $number {
            fn put(&self, to: &mut Writer<'_>) -> Option<()> {
                (*self as u64).put(to)
            }

            fn take(from: &mut Reader<'_>) -> Option<Self> {
                u64::take(from)?.try_into().ok()
            }
        }
    )*};
}

/// Those of one width.
macro_rules! fixed_code {
    ($($number:ty)*) => {$(
        impl Code for $number {
            fn put(&self, to: &mut Writer<'_>) -> Option<()> {
                to.out.extend_from_slice(&self.to_le_bytes());
                Some(())
            }

            fn take(from: &mut Reader<'_>) -> Option<Self> {
                Some(<$number>::from_le_bytes(from.array()?))
            }
        }
    )*};
}

number_code!(u16 u32 usize);
fixed_code!(i16 i32 i64 i128 f32 f64);

impl Code for Box<[u8]> {
    fn put(&self, to: &mut Writer<'_>) -> Option<()> {
        self.len().put(to)?;
        to.out.extend_from_slice(self);
        Some(())
    }

    fn take(from: &mut Reader<'_>) -> Option<Self> {
        let n = usize::take(from)?;
        from.some(n).map(Box::from)
    }
}

impl Code for Box<str> {
    fn put(&self, to: &mut Writer<'_>) -> Option<()> {
        self.len().put(to)?;
        to.out.extend_from_slice(self.as_bytes());
        Some(())
    }

    fn take(from: &mut Reader<'_>) -> Option<Self> {
        let n = usize::take(from)?;
        std::str::from_utf8(from.some(n)?).ok().map(Box::from)
    }
}

impl<T: Code> Code for Vec<T> {
    fn put(&self, to: &mut Writer<'_>) -> Option<()> {
        self.len().put(to)?;
        self.iter().try_for_each(|x| x.put(to))
    }

    fn take(from: &mut Reader<'_>) -> Option<Self> {
        let n = usize::take(from)?;
        // Each takes a byte at least, so what is read bounds what is kept; they may be larger here.
        let mut all = Vec::with_capacity(n.min(from.left.len()).min(64));
        for _ in 0..n {
            all.push(T::take(from)?);
        }
        Some(all)
    }
}

impl<T: Code> Code for Option<T> {
    fn put(&self, to: &mut Writer<'_>) -> Option<()> {
        self.is_some().put(to)?;
        self.iter().try_for_each(|x| x.put(to))
    }

    fn take(from: &mut Reader<'_>) -> Option<Self> {
        Some(match bool::take(from)? {
            true => Some(T::take(from)?),
            false => None,
        })
    }
}

impl<T: Code> Code for Box<T> {
    fn put(&self, to: &mut Writer<'_>) -> Option<()> {
        (**self).put(to)
    }

    fn take(from: &mut Reader<'_>) -> Option<Self> {
        T::take(from).map(Box::new)
    }
}

impl<T: Code> Code for std::sync::Arc<T> {
    fn put(&self, to: &mut Writer<'_>) -> Option<()> {
        (**self).put(to)
    }

    fn take(from: &mut Reader<'_>) -> Option<Self> {
        T::take(from).map(std::sync::Arc::new)
    }
}

impl<A: Code, B: Code> Code for (A, B) {
    fn put(&self, to: &mut Writer<'_>) -> Option<()> {
        self.0.put(to)?;
        self.1.put(to)
    }

    fn take(from: &mut Reader<'_>) -> Option<Self> {
        Some((A::take(from)?, B::take(from)?))
    }
}

/// A name, which has no code.
impl Code for String {
    fn put(&self, _: &mut Writer<'_>) -> Option<()> {
        Some(())
    }

    fn take(_: &mut Reader<'_>) -> Option<Self> {
        Some(String::new())
    }
}
