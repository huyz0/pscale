//! How what a transaction's groups tell each other is written, and read by nodes that trust nothing
//! they are sent.

use std::time::Duration;

use pscale_clock::Timestamp;

use crate::{
    Branch, Chain, Current, IfHeld, Insert, Isolation, LockMode, Message, Place, Probe, Say, Seek,
    Seeker, Stake, TxnError, TxnName, Way,
};

/// The most a list is given room for before any of it was read.
const ROOM: usize = 256;

/// Something that is written after other things and read back in the same order.
pub trait Wire: Sized {
    /// Writes it at the end of `out`.
    fn put(&self, out: &mut Vec<u8>);
    /// Takes it from the front of `b`; `None` if it is not there.
    fn take(b: &mut &[u8]) -> Option<Self>;

    /// Reads all of `bytes`; `None` if they are not one of these and nothing else.
    fn read(mut bytes: &[u8]) -> Option<Self> {
        let v = Self::take(&mut bytes)?;
        bytes.is_empty().then_some(v)
    }
}

macro_rules! numbers {
    ($($t:ty),*) => {$(
        impl Wire for $t {
            fn put(&self, out: &mut Vec<u8>) {
                out.extend_from_slice(&self.to_be_bytes());
            }
            fn take(b: &mut &[u8]) -> Option<Self> {
                let (head, rest) = b.split_first_chunk()?;
                *b = rest;
                Some(Self::from_be_bytes(*head))
            }
        }
    )*};
}

numbers!(u8, u32, u64);

/// Writes `bytes` behind their length.
pub fn put_bytes(bytes: &[u8], out: &mut Vec<u8>) {
    bytes.len().put(out);
    out.extend_from_slice(bytes);
}

/// Reads what [`put_bytes`] wrote, where it lies.
pub fn take_bytes<'a>(b: &mut &'a [u8]) -> Option<&'a [u8]> {
    let n = usize::take(b)?;
    let (head, rest) = b.split_at_checked(n)?;
    *b = rest;
    Some(head)
}

impl Wire for Box<[u8]> {
    fn put(&self, out: &mut Vec<u8>) {
        put_bytes(self, out);
    }
    fn take(b: &mut &[u8]) -> Option<Self> {
        take_bytes(b).map(Box::from)
    }
}

/// Writes and reads structs field by field.
#[macro_export]
macro_rules! wire_struct {
    ($($t:ident { $($f:ident),* })*) => {$(
        impl $crate::wire::Wire for $t {
            fn put(&self, out: &mut Vec<u8>) {
                $($crate::wire::Wire::put(&self.$f, out);)*
            }
            fn take(b: &mut &[u8]) -> Option<Self> {
                Some($t { $($f: $crate::wire::Wire::take(b)?),* })
            }
        }
    )*};
}

/// Writes and reads enums: a byte for the variant, then its fields.
#[macro_export]
macro_rules! wire_enum {
    ($($t:ident { $($n:literal => $v:ident $(($($f:ident),*))?),* $(,)? })*) => {$(
        impl $crate::wire::Wire for $t {
            fn put(&self, out: &mut Vec<u8>) {
                match self {
                    $($t::$v $(($($f),*))? => {
                        out.push($n);
                        $($($crate::wire::Wire::put($f, out);)*)?
                    })*
                }
            }
            fn take(b: &mut &[u8]) -> Option<Self> {
                Some(match <u8 as $crate::wire::Wire>::take(b)? {
                    $($n => $t::$v $(($({
                        let $f = $crate::wire::Wire::take(b)?;
                        $f
                    }),*))?,)*
                    _ => return None,
                })
            }
        }
    )*};
}

impl Wire for Stake {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(match self {
            Stake::Nothing => 0,
            Stake::Writes => 1,
            Stake::Reads => 2,
        });
    }
    fn take(b: &mut &[u8]) -> Option<Self> {
        Some(match u8::take(b)? {
            0 => Stake::Nothing,
            1 => Stake::Writes,
            2 => Stake::Reads,
            _ => return None,
        })
    }
}

impl Wire for bool {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(u8::from(*self));
    }
    fn take(b: &mut &[u8]) -> Option<Self> {
        match u8::take(b)? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

impl Wire for () {
    fn put(&self, _: &mut Vec<u8>) {}
    fn take(_: &mut &[u8]) -> Option<Self> {
        Some(())
    }
}

impl Wire for usize {
    fn put(&self, out: &mut Vec<u8>) {
        (*self as u64).put(out);
    }
    fn take(b: &mut &[u8]) -> Option<Self> {
        u64::take(b)?.try_into().ok()
    }
}

impl Wire for Timestamp {
    fn put(&self, out: &mut Vec<u8>) {
        self.as_u64().put(out);
    }
    fn take(b: &mut &[u8]) -> Option<Self> {
        u64::take(b).map(Timestamp::from_u64)
    }
}

impl Wire for Duration {
    fn put(&self, out: &mut Vec<u8>) {
        u64::try_from(self.as_nanos()).unwrap_or(u64::MAX).put(out);
    }
    fn take(b: &mut &[u8]) -> Option<Self> {
        u64::take(b).map(Duration::from_nanos)
    }
}

impl<T: Wire> Wire for Option<T> {
    fn put(&self, out: &mut Vec<u8>) {
        self.is_some().put(out);
        if let Some(v) = self {
            v.put(out);
        }
    }
    fn take(b: &mut &[u8]) -> Option<Self> {
        Some(match bool::take(b)? {
            true => Some(T::take(b)?),
            false => None,
        })
    }
}

impl<A: Wire, B: Wire> Wire for (A, B) {
    fn put(&self, out: &mut Vec<u8>) {
        self.0.put(out);
        self.1.put(out);
    }
    fn take(b: &mut &[u8]) -> Option<Self> {
        Some((A::take(b)?, B::take(b)?))
    }
}

/// Of lists that the sender bounds: a longer one than its bytes hold is refused where they end.
impl<T: Wire> Wire for Vec<T> {
    fn put(&self, out: &mut Vec<u8>) {
        self.len().put(out);
        self.iter().for_each(|v| v.put(out));
    }
    fn take(b: &mut &[u8]) -> Option<Self> {
        let n = usize::take(b)?;
        let mut all = Vec::with_capacity(n.min(ROOM));
        for _ in 0..n {
            all.push(T::take(b)?);
        }
        Some(all)
    }
}

wire_struct! {
    Branch { group, term, id }
    TxnName { node, start, number }
    Message { to, from, db, say }
    Chain { waits, last }
    Way { part, chain }
    Seeker { name, part, round }
    Probe { to, from, seek }
}

wire_enum! {
    Say {
        0 => Prepare(writes),
        1 => Status,
        2 => Yes(ts),
        3 => No(why),
        4 => Commit(ts),
        5 => Abort,
        6 => Ack,
        7 => Inquire,
    }
    Place {
        0 => Txn(name),
        1 => Part(branch),
    }
    Seek {
        0 => Whom,
        1 => Waits(who, ways),
        2 => Still(at, way, lasts),
        3 => Granted(at),
    }
    Insert {
        0 => Inserted,
        1 => Exists,
    }
    Current {
        0 => Same,
        1 => Changed(key),
        2 => Deleted,
        3 => SelfModified,
        4 => Held,
    }
    IfHeld {
        0 => Wait,
        1 => Skip,
        2 => Stop,
    }
    Isolation {
        0 => ReadCommitted,
        1 => RepeatableRead,
        2 => Serializable,
    }
    LockMode {
        0 => KeyShare,
        1 => Share,
        2 => NoKeyUpdate,
        3 => Update,
    }
    TxnError {
        0 => SerializationFailure,
        1 => ConcurrentDelete,
        2 => SnapshotTooOld,
        3 => Deadlock,
        4 => LockNotAvailable,
        5 => WriteSetTooLarge,
        6 => RowTooLarge,
        7 => OutOfPredicateLocks,
        8 => OutOfMemory,
        9 => LogBackpressure,
        10 => ReadOnlyTransaction,
        11 => SerializableAcrossGroups,
        12 => TooManyGroups,
        13 => ClockUnbounded,
        14 => ClockTooFar,
        15 => InFailedTransaction,
        16 => NoSuchTxn,
        17 => NoSuchSavepoint,
        18 => MovedAway,
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Debug;

    use super::*;

    /// It reads back, and nothing shorter or longer does.
    fn same<T: Wire + PartialEq + Debug>(v: T) {
        let mut b = Vec::new();
        v.put(&mut b);
        assert_eq!(T::read(&b).as_ref(), Some(&v));
        for n in 0..b.len() {
            assert_eq!(T::read(&b[..n]), None, "{v:?} cut at {n}");
        }
        b.push(0);
        assert_eq!(T::read(&b), None, "{v:?} and more");
    }

    fn part(id: u64) -> Branch {
        Branch {
            group: 1 << 40,
            term: 7,
            id,
        }
    }

    #[test]
    fn what_the_groups_say_reads_back() {
        let ts = Timestamp::from_u64(1 << 50);
        let says = [
            Say::Prepare(0),
            Say::Prepare(u64::MAX),
            Say::Status,
            Say::Yes(ts),
            Say::No(TxnError::Deadlock),
            Say::Commit(ts),
            Say::Abort,
            Say::Ack,
            Say::Inquire,
        ];
        for say in says {
            same(Message {
                to: part(3),
                from: part(4),
                db: 1 << 47,
                say,
            });
        }
    }

    #[test]
    fn a_search_for_a_deadlock_reads_back() {
        let name = TxnName {
            node: 3,
            start: 4,
            number: 5,
        };
        let way = Way {
            part: part(3),
            chain: Chain {
                waits: vec![(1, 2), (3, 4)],
                last: 5,
            },
        };
        let seeks = [
            Seek::Whom,
            Seek::Waits(name, vec![(name, way.clone()); 3]),
            Seek::Still(2, way, Duration::from_millis(3)),
            Seek::Granted(1),
        ];
        for seek in seeks {
            for to in [Place::Txn(name), Place::Part(part(9))] {
                same(Probe {
                    to,
                    from: Seeker {
                        name,
                        part: part(1),
                        round: 8,
                    },
                    seek: seek.clone(),
                });
            }
        }
    }

    #[test]
    fn every_error_reads_back() {
        let all: Vec<TxnError> = (0..=u8::MAX).filter_map(|n| TxnError::read(&[n])).collect();
        assert_eq!(all.len(), 19);
        all.into_iter().for_each(same);
    }

    #[test]
    fn what_a_row_operation_answers_reads_back() {
        same(Insert::Inserted);
        same(Insert::Exists);
        same(Current::Same);
        same(Current::Changed(Box::from(&b"key"[..])));
        same(Current::Deleted);
        same(Current::SelfModified);
        same(Current::Held);
        for held in [IfHeld::Wait, IfHeld::Skip, IfHeld::Stop] {
            same(held);
        }
        same(Isolation::ReadCommitted);
        same(Isolation::RepeatableRead);
        same(Isolation::Serializable);
        for n in 0..4 {
            same(LockMode::read(&[n]).unwrap());
        }
    }

    #[test]
    fn nonsense_is_refused() {
        assert_eq!(bool::read(&[2]), None);
        assert_eq!(Say::read(&[8]), None);
        // A length no memory has room for.
        assert_eq!(Vec::<u64>::read(&[255; 24]), None);
        same(Some((true, 4u32)));
        same(None::<u8>);
    }
}
