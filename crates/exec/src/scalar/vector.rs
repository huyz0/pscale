//! pgvector's `vector`: a port of its `vector.c` (0.8.0). A value is its elements, each four bytes
//! little-endian and finite, without its dimensions, which are its length over four. There is at
//! least one.

pub mod dist;
mod read;

use std::cell::Cell;
use std::cmp::Ordering;
use std::convert::Infallible;

use super::float::push_ascii;
use super::ops::{float_overflow, float_underflow};
use pscale_float::{FLOAT_LEN, float4_into};

use crate::error::{ExecError, Result, SqlState};
use crate::types::{Datum, TypeKind};

pub(crate) use read::read;

/// The most dimensions a value or a type has.
pub const MOST: usize = 16_000;

/// A `vector`.
#[derive(Clone, Copy, Debug)]
pub struct Vector<'a>(&'a [u8]);

fn data(message: String) -> ExecError {
    ExecError::new(SqlState::DataException, message)
}

/// Whether a value may have so many dimensions.
pub fn check_dims(n: usize) -> Result<()> {
    if n < 1 {
        return Err(data("vector must have at least 1 dimension".into()));
    }
    if n > MOST {
        return Err(ExecError::new(
            SqlState::ProgramLimitExceeded,
            format!("vector cannot have more than {MOST} dimensions"),
        ));
    }
    Ok(())
}

/// Whether a value of `n` dimensions is of `vector(typmod)`, or of `vector` for -1.
pub fn check_expected(typmod: i32, n: usize) -> Result<()> {
    if typmod != -1 && usize::try_from(typmod) != Ok(n) {
        return Err(data(format!("expected {typmod} dimensions, not {n}")));
    }
    Ok(())
}

/// Whether two values of so many dimensions can be combined.
#[inline]
pub(crate) fn check_same(a: usize, b: usize) -> Result<()> {
    if a != b {
        return Err(data(format!("different vector dimensions {a} and {b}")));
    }
    Ok(())
}

/// Whether `v` may be an element.
#[inline]
pub fn check_element(v: f32) -> Result<()> {
    if v.is_finite() {
        return Ok(());
    }
    Err(data(
        match v.is_nan() {
            true => "NaN not allowed in vector",
            false => "infinite value not allowed in vector",
        }
        .into(),
    ))
}

/// What [`Vector::cosines`] knows of the row before.
#[derive(Clone, Copy)]
pub(crate) enum Last<'a> {
    /// There was none.
    None,
    /// Its two values, neither of which was in the row before it.
    Row(Vector<'a>, Vector<'a>),
    /// The value that was in it and in the one before, and its product with itself.
    Fixed(Vector<'a>, f32),
}

/// The cosine distance of two values by their product and by that of each with itself.
#[inline]
fn cosine(ab: f32, aa: f32, bb: f32) -> f64 {
    let like = f64::from(ab) / (f64::from(aa) * f64::from(bb)).sqrt();
    // Branches, which are foreseen: `clamp` waits for the root and the quotient.
    match like {
        1.0.. => 0.0,
        ..=-1.0 => 2.0,
        _ => 1.0 - like,
    }
}

impl<'a> Vector<'a> {
    /// The value whose bytes these are.
    #[inline]
    pub fn of(bytes: &'a [u8]) -> Vector<'a> {
        Vector(bytes)
    }

    /// The same, if they are a value's.
    pub fn checked(bytes: &'a [u8]) -> Option<Vector<'a>> {
        let v = Vector(bytes);
        let whole = bytes.len().is_multiple_of(4) && (1..=MOST).contains(&v.dims());
        (whole && dist::all_finite(bytes)).then_some(v)
    }

    /// Its bytes.
    #[inline]
    pub fn bytes(self) -> &'a [u8] {
        self.0
    }

    /// How many dimensions it has.
    #[inline]
    pub fn dims(self) -> usize {
        self.0.len() / 4
    }

    /// Its elements.
    #[inline]
    pub fn elements(self) -> impl ExactSizeIterator<Item = f32> + Clone + 'a {
        let each = self.0.as_chunks::<4>().0.iter();
        each.map(|b| f32::from_le_bytes(*b))
    }

    /// As a value.
    pub fn datum(self) -> Datum {
        Datum::Packed(TypeKind::Vector, self.0.into())
    }

    /// `vector_out`.
    pub fn write(self, out: &mut String) {
        let _: std::result::Result<(), Infallible> = self.texts(|text| {
            push_ascii(out, text);
            Ok(())
        });
    }

    /// `vector_out` in pieces, each ASCII, of many elements, so that who takes them makes room, or looks
    /// whether they are UTF-8, once for all of them.
    pub(crate) fn texts<E>(
        self,
        mut put: impl FnMut(&[u8]) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        let mut text = [0; 32 * (FLOAT_LEN + 1)];
        put(b"[")?;
        for (i, some) in self.0.chunks(32 * 4).enumerate() {
            let mut len = 0;
            for v in some.as_chunks::<4>().0 {
                text[len] = b',';
                len += 1;
                if let Some(buf) = text[len..].first_chunk_mut() {
                    len += float4_into(f32::from_le_bytes(*v), buf);
                }
            }
            put(&text[usize::from(i == 0)..len])?;
        }
        put(b"]")
    }

    fn check_same(self, other: Vector<'_>) -> Result<()> {
        check_same(self.dims(), other.dims())
    }

    /// `l2_distance`, `<->`.
    #[inline]
    pub fn l2(self, other: Vector<'_>) -> Result<f64> {
        Ok(self.l2_squared(other)?.sqrt())
    }

    /// `vector_l2_squared_distance`.
    #[inline]
    pub fn l2_squared(self, other: Vector<'_>) -> Result<f64> {
        self.check_same(other)?;
        Ok(dist::l2_squared(self.0, other.0).into())
    }

    /// `inner_product`, of which `<#>` is the negative.
    #[inline]
    pub fn inner(self, other: Vector<'_>) -> Result<f64> {
        self.check_same(other)?;
        Ok(dist::inner(self.0, other.0).into())
    }

    /// `cosine_distance`, `<=>`: NaN if one is zero.
    #[inline]
    pub fn cosine(self, other: Vector<'_>) -> Result<f64> {
        self.check_same(other)?;
        let (ab, aa, bb) = dist::products_of_both(self.0, other.0);
        Ok(cosine(ab, aa, bb))
    }

    /// [`Vector::cosine`] of one row after another, where one side may be the same in each, that of a
    /// search: its product with itself is had once then.
    #[inline]
    pub(crate) fn cosines(last: &Cell<Last<'a>>, a: Self, b: Self) -> Result<f64> {
        a.check_same(b)?;
        let same = |x: Self, y: Self| std::ptr::eq(x.0, y.0);
        let (row, fixed, own) = match last.get() {
            Last::Fixed(v, own) if same(v, b) => (a, v, own),
            Last::Fixed(v, own) if same(v, a) => (b, v, own),
            Last::Row(x, y) if same(x, a) || same(y, b) => {
                let (row, fixed) = if same(y, b) { (a, b) } else { (b, a) };
                let own = dist::inner(fixed.0, fixed.0);
                last.set(Last::Fixed(fixed, own));
                (row, fixed, own)
            }
            _ => {
                last.set(Last::Row(a, b));
                return a.cosine(b);
            }
        };
        let (ab, aa) = dist::products(row.0, fixed.0);
        Ok(cosine(ab, aa, own))
    }

    /// `l1_distance`, `<+>`.
    #[inline]
    pub fn l1(self, other: Vector<'_>) -> Result<f64> {
        self.check_same(other)?;
        Ok(dist::l1(self.0, other.0).into())
    }

    /// `vector_spherical_distance`: the angle between two of length one, over pi.
    pub fn spherical(self, other: Vector<'_>) -> Result<f64> {
        Ok(self.inner(other)?.clamp(-1.0, 1.0).acos() / std::f64::consts::PI)
    }

    /// `vector_norm`: its length.
    pub fn norm(self) -> f64 {
        dist::square_sum(self.0).sqrt()
    }

    /// Appends `l2_normalize` of it.
    pub fn normalize(self, out: &mut Vec<u8>) -> Result<()> {
        let norm = self.norm();
        if norm > 0.0 {
            return self.map(out, |v| (f64::from(v) / norm) as f32);
        }
        out.resize(out.len() + self.0.len(), 0);
        Ok(())
    }

    /// Appends `f` of each element, or fails if one is infinite.
    #[inline]
    fn map(self, out: &mut Vec<u8>, f: impl Fn(f32) -> f32) -> Result<()> {
        let from = out.len();
        out.extend(self.elements().flat_map(|v| f(v).to_le_bytes()));
        match dist::all_finite(&out[from..]) {
            true => Ok(()),
            false => Err(float_overflow()),
        }
    }

    /// Appends `f` of each two elements.
    #[inline]
    fn zip(self, other: Vector<'_>, out: &mut Vec<u8>, f: impl Fn(f32, f32) -> f32) -> Result<()> {
        self.check_same(other)?;
        let from = out.len();
        out.resize(from + self.0.len(), 0);
        let (a, b) = (self.0.as_chunks::<4>().0, other.0.as_chunks::<4>().0);
        let to = out[from..].as_chunks_mut::<4>().0;
        for ((to, a), b) in to.iter_mut().zip(a).zip(b) {
            *to = f(f32::from_le_bytes(*a), f32::from_le_bytes(*b)).to_le_bytes();
        }
        match dist::all_finite(&out[from..]) {
            true => Ok(()),
            false => Err(float_overflow()),
        }
    }

    /// Appends `vector_add`, `+`.
    pub fn add(self, other: Vector<'_>, out: &mut Vec<u8>) -> Result<()> {
        self.zip(other, out, |a, b| a + b)
    }

    /// Appends `vector_sub`, `-`.
    pub fn sub(self, other: Vector<'_>, out: &mut Vec<u8>) -> Result<()> {
        self.zip(other, out, |a, b| a - b)
    }

    /// Appends `vector_mul`, `*`: element by element.
    pub fn mul(self, other: Vector<'_>, out: &mut Vec<u8>) -> Result<()> {
        self.check_same(other)?;
        let lost = |a: f32, b: f32| a * b == 0.0 && a != 0.0 && b != 0.0;
        let mut all = self.elements().zip(other.elements());
        // The first element that does not fit says which error it is.
        let bad = all.find(|&(a, b)| lost(a, b) || (a * b).is_infinite());
        match bad {
            Some((a, b)) if lost(a, b) => Err(float_underflow()),
            Some(_) => Err(float_overflow()),
            None => self.zip(other, out, |a, b| a * b),
        }
    }

    /// Appends `vector_concat`, `||`.
    pub fn concat(self, other: Vector<'_>, out: &mut Vec<u8>) -> Result<()> {
        check_dims(self.dims() + other.dims())?;
        out.extend_from_slice(self.0);
        out.extend_from_slice(other.0);
        Ok(())
    }

    /// `subvector`: `count` elements from the `start`th on, those there are.
    pub fn part(self, start: i32, count: i32) -> Result<Vector<'a>> {
        let n = self.dims() as i64;
        let (start, count) = (i64::from(start), i64::from(count));
        let end = (start + count).min(n + 1);
        let start = start.max(1);
        if end <= start {
            check_dims(0)?;
        }
        Ok(Vector(
            &self.0[(start - 1) as usize * 4..(end - 1) as usize * 4],
        ))
    }
}

/// `vector_cmp`: by the elements, and then by how many there are.
impl Ord for Vector<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        // Bytes that are the same are so quickly passed over, and most values differ early.
        let differ = self
            .elements()
            .zip(other.elements())
            .find(|(a, b)| a != b)
            .and_then(|(a, b)| a.partial_cmp(&b));
        differ.unwrap_or_else(|| self.dims().cmp(&other.dims()))
    }
}

impl PartialOrd for Vector<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// As `vector_eq`: 0 and -0 are the same.
impl PartialEq for Vector<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.0.len() == other.0.len() && dist::equal(self.0, other.0)
    }
}

impl Eq for Vector<'_> {}
