//! Arrays as columns, rows and [`Datum::Array`](super::Datum) hold them.
//!
//! What describes an array stands behind its elements, so that one is
//! written front to back without knowing how long it will be:
//!
//! - the elements, each packed as in a row value. One of a fixed width that
//!   is null is zeros, so element `i` is found by its number;
//! - for elements of no fixed width, where each ends (`u32`);
//! - if any element is null, a bitmap of those that are;
//! - each dimension's length and lower bound (`i32`), outermost first;
//! - the OID of the elements' type (`u32`), `text` for `varchar`;
//! - the number of dimensions, 0 to 6, with the top bit set for nulls.
//!
//! An array without elements has no dimensions. Two arrays of a type whose
//! equal values have equal bytes are thus equal if their bytes are.

use std::cmp::Ordering;

use super::packed::{is_bytewise, le, pack, unpack, width, with_cmp};
use super::{Datum, TypeKind};
use crate::batch::offset;
use crate::error::{ExecError, Result, SqlState};
use crate::eval::room::{FREE, Room};
use crate::memory::MemoryBudget;

/// `MAXDIM`.
pub const MAX_DIMS: usize = 6;
/// `MaxArraySize`, the most elements.
pub const MAX_ITEMS: usize = MAX_BYTES / 8;

/// `MaxAllocSize`.
pub(crate) const MAX_BYTES: usize = 0x3FFF_FFFF;

/// The top bit of the last byte.
const HAS_NULLS: u8 = 0x80;
/// The element type and the last byte.
const TAIL: usize = 5;

/// A dimension: how many elements it has, and the first one's subscript.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dim {
    /// How many.
    pub len: i32,
    /// The first subscript.
    pub lower: i32,
}

impl Dim {
    /// The last subscript.
    pub fn upper(self) -> i32 {
        self.lower.wrapping_add(self.len).wrapping_sub(1)
    }
}

/// An array's parts, borrowed from its bytes.
#[derive(Clone, Copy, Debug)]
pub struct ArrayRef<'a> {
    element: TypeKind,
    len: usize,
    /// The packed elements' width; 0 if they have none.
    width: usize,
    data: &'a [u8],
    ends: &'a [u8],
    /// Empty if no element is null.
    nulls: &'a [u8],
    dims: &'a [u8],
}

impl<'a> ArrayRef<'a> {
    /// The array that `b` holds; `None` if its lengths do not add up.
    #[inline]
    pub fn new(b: &'a [u8]) -> Option<ArrayRef<'a>> {
        let (rest, tail) = b.split_last_chunk::<TAIL>()?;
        let element = TypeKind::of_oid(u32::from_le_bytes(le(tail)))?;
        let ndim = usize::from(tail[4] & !HAS_NULLS);
        let (rest, dims) = rest.split_at_checked(rest.len().checked_sub(8 * ndim)?)?;
        let mut len = usize::from(ndim > 0);
        for d in dims.chunks_exact(8) {
            let n = usize::try_from(i32::from_le_bytes(le(d))).ok()?;
            len = len.checked_mul(n)?;
        }
        let nulls = if tail[4] & HAS_NULLS == 0 {
            0
        } else {
            len.div_ceil(8)
        };
        let (rest, nulls) = rest.split_at_checked(rest.len().checked_sub(nulls)?)?;
        let width = width(element).unwrap_or(0);
        let ends = if width == 0 { len.checked_mul(4)? } else { 0 };
        let (data, ends) = rest.split_at_checked(rest.len().checked_sub(ends)?)?;
        let filled = match (width, ends.last_chunk::<4>()) {
            (0, last) => last.map_or(0, |e| u32::from_le_bytes(*e) as usize),
            _ => len.checked_mul(width)?,
        };
        let whole = data.len() == filled && ndim <= MAX_DIMS && (ndim == 0) == (len == 0);
        whole.then_some(ArrayRef {
            element,
            len,
            width,
            data,
            ends,
            nulls,
            dims,
        })
    }

    /// The array of a value made by this crate.
    #[inline]
    pub(crate) fn of(b: &'a [u8]) -> ArrayRef<'a> {
        ArrayRef::new(b).expect("a whole array")
    }

    /// The array that stored bytes hold, if every part of them is as one of
    /// `element` is written.
    pub fn checked(b: &'a [u8], element: TypeKind) -> Option<ArrayRef<'a>> {
        let a = ArrayRef::new(b)?;
        let mut from = 0;
        let in_order = a.ends.chunks_exact(4).all(|e| {
            let end = u32::from_le_bytes(le(e));
            std::mem::replace(&mut from, end) <= end
        });
        let whole = |i: usize| match (a.item(i), element) {
            (None, _) => true,
            (Some(b), TypeKind::Bool) => b[0] <= 1,
            (Some(b), k) if k.is_string() => std::str::from_utf8(b).is_ok(),
            _ => true,
        };
        let checked = element == TypeKind::Bool || element.is_string();
        let whole = a.element == tag(element)
            && in_order
            && a.len <= MAX_ITEMS
            && (!checked || (0..a.len).all(whole));
        whole.then_some(a)
    }

    /// The elements' kind; `text` where it was `varchar`.
    #[inline]
    pub fn element(&self) -> TypeKind {
        self.element
    }

    /// How many elements it has, in all its dimensions.
    #[inline]
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.len
    }

    /// How many dimensions it has: none if it has no elements.
    #[inline]
    pub fn ndim(&self) -> usize {
        self.dims.len() / 8
    }

    /// Dimension `i`, the outermost being 0.
    #[inline]
    pub fn dim(&self, i: usize) -> Option<Dim> {
        let d = self.dims.get(8 * i..8 * i + 8)?;
        Some(Dim {
            len: i32::from_le_bytes(le(d)),
            lower: i32::from_le_bytes(le(&d[4..])),
        })
    }

    /// Every dimension.
    pub fn dims(self) -> impl Iterator<Item = Dim> + 'a {
        self.dims.chunks_exact(8).map(|d| Dim {
            len: i32::from_le_bytes(le(d)),
            lower: i32::from_le_bytes(le(&d[4..])),
        })
    }

    /// Whether an element may be null.
    #[inline]
    pub fn has_nulls(&self) -> bool {
        !self.nulls.is_empty()
    }

    /// Whether element `i`, in the order they are stored, is null.
    #[inline]
    pub fn is_null(&self, i: usize) -> bool {
        self.has_nulls() && self.nulls[i / 8] >> (i % 8) & 1 == 1
    }

    /// The packed element `i`, a null's zeros or nothing.
    #[inline]
    pub(crate) fn raw(&self, i: usize) -> &'a [u8] {
        if self.width > 0 {
            return &self.data[i * self.width..(i + 1) * self.width];
        }
        let end = |i: usize| u32::from_le_bytes(le(&self.ends[4 * i..])) as usize;
        let from = if i == 0 { 0 } else { end(i - 1) };
        &self.data[from..end(i)]
    }

    /// Every element, if they have `W` bytes each; a null's are zeros.
    #[inline]
    pub(crate) fn fixed<const W: usize>(&self) -> &'a [[u8; W]] {
        self.data.as_chunks().0
    }

    /// The packed element `i`; `None` for null.
    #[inline]
    pub fn item(&self, i: usize) -> Option<&'a [u8]> {
        (!self.is_null(i)).then(|| self.raw(i))
    }

    /// Element `i` as a value.
    pub fn datum(&self, i: usize) -> Datum {
        self.item(i)
            .map_or(Datum::Null, |b| unpack(self.element, b))
    }

    /// Every element as a value.
    pub fn datums(self) -> impl Iterator<Item = Datum> + 'a {
        (0..self.len).map(move |i| self.datum(i))
    }

    /// Which element the subscripts name, one for each dimension; `None` if
    /// they name none (`ArrayGetOffset`).
    #[inline]
    pub fn position(&self, subscripts: impl ExactSizeIterator<Item = i32>) -> Option<usize> {
        if subscripts.len() != self.ndim() || self.len == 0 {
            return None;
        }
        let mut at = 0;
        for (s, d) in subscripts.zip(self.dims()) {
            let i = i64::from(s) - i64::from(d.lower);
            if !(0..i64::from(d.len)).contains(&i) {
                return None;
            }
            at = at * d.len as usize + i as usize;
        }
        Some(at)
    }
}

/// The kind arrays of `element` are marked with: a `varchar` is a `text`
/// to every function, and so are arrays of them.
pub(crate) fn tag(element: TypeKind) -> TypeKind {
    match element {
        TypeKind::Varchar => TypeKind::Text,
        k => k,
    }
}

/// `array_eq`: the same dimensions, bounds and elements, two nulls being
/// equal.
pub(crate) fn equal(a: &[u8], b: &[u8]) -> bool {
    if a == b {
        return true;
    }
    let (x, y) = (ArrayRef::of(a), ArrayRef::of(b));
    if is_bytewise(x.element) || x.dims != y.dims || x.nulls != y.nulls {
        return false;
    }
    with_cmp!(x.element, |cmp| {
        (0..x.len).all(|i| x.is_null(i) || cmp(x.raw(i), y.raw(i)).is_eq())
    })
}

/// `array_cmp`: the elements in turn, a null above every value, then how
/// many there are, then the dimensions.
pub(crate) fn compare(a: &[u8], b: &[u8]) -> Ordering {
    let (x, y) = (ArrayRef::of(a), ArrayRef::of(b));
    let n = x.len.min(y.len);
    let nulls = x.has_nulls() || y.has_nulls();
    let elements = with_cmp!(x.element, |cmp| {
        let mut o = Ordering::Equal;
        for i in 0..n {
            o = match nulls && (x.is_null(i) || y.is_null(i)) {
                true => x.is_null(i).cmp(&y.is_null(i)),
                false => cmp(x.raw(i), y.raw(i)),
            };
            if o.is_ne() {
                break;
            }
        }
        o
    });
    let dims = |f: fn(Dim) -> i32| x.dims().map(f).cmp(y.dims().map(f));
    elements
        .then(x.len.cmp(&y.len))
        .then(x.ndim().cmp(&y.ndim()))
        .then_with(|| dims(|d| d.len))
        .then_with(|| dims(|d| d.lower))
}

/// `54000`: more bytes than a value may have, or more elements.
#[cold]
pub(crate) fn too_large(most: usize) -> ExecError {
    let message = format!("array size exceeds the maximum allowed ({most})");
    ExecError::new(SqlState::ProgramLimitExceeded, message)
}

/// `54000`: more than six dimensions.
#[cold]
pub(crate) fn too_deep(ndim: usize) -> ExecError {
    let message =
        format!("number of array dimensions ({ndim}) exceeds the maximum allowed ({MAX_DIMS})");
    ExecError::new(SqlState::ProgramLimitExceeded, message)
}

/// The length of an array of these dimensions (`ArrayGetNItems` and
/// `ArrayCheckBounds`).
pub fn items(dims: &[Dim]) -> Result<usize> {
    let mut n = usize::from(!dims.is_empty());
    for d in dims {
        let len = usize::try_from(d.len).map_err(|_| too_large(MAX_ITEMS))?;
        let all = n.checked_mul(len).filter(|n| *n <= i32::MAX as usize);
        n = all.ok_or_else(|| too_large(MAX_ITEMS))?;
    }
    if n > MAX_ITEMS {
        return Err(too_large(MAX_ITEMS));
    }
    for d in dims {
        if d.lower.checked_add(d.len).is_none() {
            let message = format!("array lower bound is too large: {}", d.lower);
            return Err(ExecError::new(SqlState::ProgramLimitExceeded, message));
        }
    }
    Ok(n)
}

/// The bytes of an array of these dimensions, whose elements, of kind
/// `element`, `each` gives in turn by their places.
pub fn build<E: From<ExecError>>(
    element: TypeKind,
    dims: &[Dim],
    mut each: impl FnMut(usize) -> std::result::Result<Datum, E>,
) -> std::result::Result<Box<[u8]>, E> {
    let (mut out, mut writer) = (Vec::new(), ArrayWriter::new(element, None));
    writer.start(&out);
    for i in 0..items(dims)? {
        match each(i)? {
            Datum::Null => writer.null(&mut out)?,
            d => {
                match d.bytes() {
                    Some(b) => out.extend_from_slice(b),
                    None => pack(&d, &mut out),
                }
                writer.item(&out)?;
            }
        }
    }
    writer.finish(dims, &mut out);
    Ok(out.into())
}

/// Writes arrays, one after another, each behind what its buffer holds
/// already: every element's bytes, then [`ArrayWriter::item`] or, with no
/// bytes, [`ArrayWriter::null`], then [`ArrayWriter::finish`].
#[derive(Debug)]
pub(crate) struct ArrayWriter<'e> {
    element: TypeKind,
    width: usize,
    /// Where this array's elements start in the buffer.
    from: usize,
    len: usize,
    ends: Vec<u32>,
    /// As long as its last null needs; empty without one.
    nulls: Vec<u8>,
    room: Room<'e>,
    /// The length of the buffer that is counted by who gave it.
    counted: usize,
    /// How many bytes there is room for.
    most: usize,
}

impl<'e> ArrayWriter<'e> {
    /// One whose memory beside the buffer it writes to, and what it adds to
    /// that past the room it finds, counts against `budget`.
    pub(crate) fn new(element: TypeKind, budget: Option<&'e MemoryBudget>) -> ArrayWriter<'e> {
        ArrayWriter {
            element: tag(element),
            width: width(element).unwrap_or(0),
            from: 0,
            len: 0,
            ends: Vec::new(),
            nulls: Vec::new(),
            room: Room::new(budget),
            counted: 0,
            most: FREE,
        }
    }

    /// Begins an array at the end of `out`.
    pub(crate) fn start(&mut self, out: &Vec<u8>) {
        self.counted = out.capacity();
        self.from = out.len();
        self.len = 0;
        self.ends.clear();
        self.nulls.clear();
    }

    /// How many elements it has so far.
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// Ends an element, whose bytes `out` has.
    #[inline]
    pub(crate) fn item(&mut self, out: &[u8]) -> Result<()> {
        if self.width == 0 {
            self.ends.push(offset(out.len() - self.from)?);
        }
        self.len += 1;
        self.check(out)
    }

    /// Fails once the array is longer than any may be, or than the budget
    /// has room for.
    #[inline]
    fn check(&mut self, out: &[u8]) -> Result<()> {
        // The next element's end is counted before it is there.
        let beside = 4 * (self.ends.len() + 1) + self.nulls.len();
        let bytes = beside + out.len().saturating_sub(self.counted);
        if self.len > MAX_ITEMS || bytes > self.most || out.len() - self.from > MAX_BYTES {
            return self.grow(bytes, out.len() - self.from);
        }
        Ok(())
    }

    #[cold]
    fn grow(&mut self, bytes: usize, len: usize) -> Result<()> {
        if self.len > MAX_ITEMS {
            return Err(too_large(MAX_ITEMS));
        }
        if len > MAX_BYTES {
            return Err(too_large(MAX_BYTES));
        }
        self.most = bytes.next_power_of_two();
        self.room.fit(self.most)
    }

    /// Adds a null.
    pub(crate) fn null(&mut self, out: &mut Vec<u8>) -> Result<()> {
        let i = self.len;
        self.nulls.resize(i / 8 + 1, 0);
        self.nulls[i / 8] |= 1 << (i % 8);
        out.resize(out.len() + self.width, 0);
        self.item(out)
    }

    /// Adds a packed element, or a null.
    #[inline]
    pub(crate) fn push(&mut self, item: Option<&[u8]>, out: &mut Vec<u8>) -> Result<()> {
        match item {
            None => self.null(out),
            Some(b) => {
                out.extend_from_slice(b);
                self.item(out)
            }
        }
    }

    /// Adds the elements `range` of `a`, whose kind is this one's.
    pub(crate) fn extend(
        &mut self,
        a: &ArrayRef<'_>,
        range: std::ops::Range<usize>,
        out: &mut Vec<u8>,
    ) -> Result<()> {
        if self.width > 0 && !a.has_nulls() {
            out.extend_from_slice(&a.data[range.start * a.width..range.end * a.width]);
            self.len += range.len();
            return self.check(out);
        }
        range
            .into_iter()
            .try_for_each(|i| self.push(a.item(i), out))
    }

    /// The bytes that [`ArrayWriter::finish`] appends for `ndim` dimensions.
    pub(crate) fn tail(&self, ndim: usize) -> usize {
        4 * self.ends.len() + self.len.div_ceil(8) + 8 * ndim + TAIL
    }

    /// Ends the array, whose dimensions have as many elements as it does.
    pub(crate) fn finish(&mut self, dims: &[Dim], out: &mut Vec<u8>) {
        out.reserve(self.tail(dims.len()));
        for e in &self.ends {
            out.extend_from_slice(&e.to_le_bytes());
        }
        if !self.nulls.is_empty() {
            self.nulls.resize(self.len.div_ceil(8), 0);
            out.extend_from_slice(&self.nulls);
        }
        let dims = if self.len == 0 { &[] } else { dims };
        for d in dims {
            out.extend_from_slice(&d.len.to_le_bytes());
            out.extend_from_slice(&d.lower.to_le_bytes());
        }
        out.extend_from_slice(&self.element.oid().to_le_bytes());
        let nulls = if self.nulls.is_empty() { 0 } else { HAS_NULLS };
        out.push(dims.len() as u8 | nulls);
    }
}
