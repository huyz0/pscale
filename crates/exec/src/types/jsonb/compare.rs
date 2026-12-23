//! Order, equality, hashes and containment of documents.

use std::cmp::Ordering;

use super::number::{self, order};
use super::{Item, JsonbRef, Shape, Tag, Token, Walk};

/// How many containers in one another [`alike`] looks into by a call each.
const CALLS: usize = 64;

/// The rank of a value's type (`jbvType`).
#[inline]
fn rank(tag: Tag) -> u8 {
    match tag {
        Tag::Null => 0,
        Tag::String => 1,
        Tag::Int | Tag::Decimal | Tag::Big => 2,
        Tag::True | Tag::False => 3,
        Tag::Container => 4,
    }
}

#[inline]
fn token_rank(t: &Token<'_>) -> u8 {
    match t {
        Token::Scalar(i) => rank(i.tag),
        Token::Key(_) => 1,
        Token::Begin(Shape::Object, _) => 5,
        Token::Begin(..) => 4,
        Token::End(_) => 6,
    }
}

/// `compareJsonbScalarValue`.
#[inline]
fn scalars(a: Item<'_>, b: Item<'_>) -> Ordering {
    rank(a.tag).cmp(&rank(b.tag)).then_with(|| match a.tag {
        Tag::String => a.bytes.cmp(b.bytes),
        Tag::True | Tag::False => (a.tag == Tag::True).cmp(&(b.tag == Tag::True)),
        _ => match (a.number(), b.number()) {
            (Some(x), Some(y)) => order(x, y),
            _ => Ordering::Equal,
        },
    })
}

/// `compareJsonbContainers`: type by type, a container by how many it has
/// before what they are. A scalar alone is an array of one here, so `[]` is
/// below it and every other array above.
pub(crate) fn compare(a: &[u8], b: &[u8]) -> Ordering {
    let (mut x, mut y) = (Walk::new(JsonbRef::of(a)), Walk::new(JsonbRef::of(b)));
    loop {
        let (Some(s), Some(t)) = (x.next(), y.next()) else {
            // Documents that agreed so far end together.
            return Ordering::Equal;
        };
        let o = match (s, t) {
            (Token::Scalar(s), Token::Scalar(t)) => scalars(s, t),
            (Token::Key(s), Token::Key(t)) => s.cmp(t),
            (Token::Begin(s, n), Token::Begin(t, m))
                if (s == Shape::Object) == (t == Shape::Object) =>
            {
                n.cmp(&m)
                    .then_with(|| (s != Shape::Scalar).cmp(&(t != Shape::Scalar)))
            }
            (s, t) => token_rank(&s).cmp(&token_rank(&t)),
        };
        if o.is_ne() {
            return o;
        }
    }
}

/// `jsonb_eq`.
#[inline]
pub(crate) fn equal(a: &[u8], b: &[u8]) -> bool {
    a == b || alike(a, b, CALLS)
}

/// Whether documents of other bytes are equal, which only the scale of a number in them can make
/// them: all but the numbers has to be the same. It calls itself for `calls` containers in one
/// another; what is deeper is walked.
fn alike(a: &[u8], b: &[u8], calls: usize) -> bool {
    if calls == 0 {
        return compare(a, b).is_eq();
    }
    let (a, b) = (JsonbRef::of(a), JsonbRef::of(b));
    if a.shape != b.shape || a.len != b.len {
        return false;
    }
    if a.shape == Shape::Object {
        let keys = a.start(a.len);
        if a.ends[..4 * a.len] != b.ends[..4 * b.len] || a.data[..keys] != b.data[..keys] {
            return false;
        }
    }
    (0..a.len).all(|i| {
        let (x, y) = (a.value(i), b.value(i));
        match (x.container(), y.container()) {
            (Some(_), Some(_)) => x.bytes == y.bytes || alike(x.bytes, y.bytes, calls - 1),
            (None, None) => same(x, y),
            _ => false,
        }
    })
}

/// A hash that equal documents share: `mix` folds in a word, `bytes` hashes
/// a string.
pub(crate) fn hash(b: &[u8], mix: impl Fn(u64, u64) -> u64, bytes: impl Fn(&[u8]) -> u64) -> u64 {
    let mut h = 0;
    for t in Walk::new(JsonbRef::of(b)) {
        h = match t {
            Token::Begin(s, n) => mix(h, (s as u64) << 32 | n as u64),
            Token::Key(k) => mix(h, bytes(k)),
            Token::End(_) => h,
            Token::Scalar(i) => {
                let h = mix(h, rank(i.tag).into());
                match i.tag {
                    Tag::String => mix(h, bytes(i.bytes)),
                    Tag::True => mix(h, 1),
                    Tag::Int => mix(h, bytes(i.bytes)),
                    Tag::Decimal | Tag::Big => mix(h, decimal(i, &bytes)),
                    _ => h,
                }
            }
        };
    }
    h
}

/// A number's hash: an integer's is that of its bytes, whatever its scale.
fn decimal(i: Item<'_>, bytes: impl Fn(&[u8]) -> u64) -> u64 {
    let Some(n) = i.number() else {
        return 0;
    };
    if let Some(n) = n.normal() {
        return bytes(number::packed(n, &mut [0; 18]));
    }
    let d = n.decimal();
    let mut packed = d.point.to_le_bytes().to_vec();
    packed.push(d.sign as u8);
    packed.extend_from_slice(&d.digits);
    bytes(&packed)
}

/// `equalsJsonbScalarValue`, false where the types differ.
#[inline]
fn same(a: Item<'_>, b: Item<'_>) -> bool {
    match (a.tag, b.tag) {
        (x, y) if x == y && a.bytes == b.bytes => true,
        (Tag::String, _) | (_, Tag::String) => false,
        _ => scalars(a, b).is_eq(),
    }
}

/// `a @> b` (`jsonb_contains`): every pair of `b` is in `a`, and every
/// element, wherever it stands and however often. An array contains a
/// scalar that it has.
pub(crate) fn contains(a: &[u8], b: &[u8]) -> bool {
    let (a, b) = (JsonbRef::of(a), JsonbRef::of(b));
    (a.shape == Shape::Object) == (b.shape == Shape::Object) && within(a, b)
}

/// Whether `b` is in `a`. It calls itself as deep as `b` nests, at most
/// `MAX_DEPTH`, for which a server's threads have the stack.
fn within(a: JsonbRef<'_>, b: JsonbRef<'_>) -> bool {
    if b.shape == Shape::Object {
        // The keys of both are in order, so each is looked for after the last.
        return a.shape == Shape::Object
            && a.len >= b.len
            && (0..b.len).all(|i| {
                a.get(b.key(i)).is_some_and(|x| {
                    let y = b.value(i);
                    match (x.container(), y.container()) {
                        (Some(x), Some(y)) => within(x, y),
                        (None, None) => same(x, y),
                        _ => false,
                    }
                })
            });
    }
    if a.shape == Shape::Object || (a.shape == Shape::Scalar && b.shape == Shape::Array) {
        return false;
    }
    b.values().all(|y| match y.container() {
        None => a.values().any(|x| x.tag != Tag::Container && same(x, y)),
        Some(y) => a.values().filter_map(Item::container).any(|x| within(x, y)),
    })
}
