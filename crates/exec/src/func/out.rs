//! Where functions of texts write their results.

use std::borrow::Cow;

use super::kernel::{LONGEST, too_long, validity};
use crate::batch::{Column, Sel, Values, offset};
use crate::bitmap::Bitmap;
use crate::error::Result;
use crate::eval::Val;
use crate::eval::room::Room;
use crate::memory::{MemoryBudget, Reservation};
use crate::scalar::search;
use crate::types::jsonb::Notes;
use crate::types::{Datum, SqlType, TypeKind};

/// Where a function writes its string: behind the rows before it.
pub(crate) struct Out<'a> {
    data: Vec<u8>,
    /// Where this row's value starts.
    from: usize,
    /// The longest a value may be.
    most: usize,
    pub(super) room: Room<'a>,
    /// A value printed on its way into the string.
    pub(super) scratch: String,
    /// What the documents written before leave to the next.
    pub(crate) notes: Notes,
}

impl<'a> Out<'a> {
    /// The rows written, as a column.
    pub(crate) fn column(
        self,
        ty: SqlType,
        offsets: Vec<u32>,
        validity: Option<Bitmap>,
    ) -> Val<'static> {
        Val::Col(Cow::Owned(Column {
            ty,
            values: Values::Bytes {
                offsets,
                data: self.data,
            },
            validity,
            charge: self.room.charge(),
        }))
    }

    /// What it counts against.
    pub(crate) fn budget(&self) -> Option<&'a MemoryBudget> {
        self.room.budget()
    }

    pub(crate) fn new(budget: Option<&'a MemoryBudget>) -> Out<'a> {
        Out::over(Vec::new(), Room::new(budget))
    }

    /// One that goes on behind what `data` has, which `room` counts.
    pub(crate) fn over(data: Vec<u8>, room: Room<'a>) -> Out<'a> {
        Out {
            from: data.len(),
            data,
            most: LONGEST,
            room,
            scratch: String::new(),
            notes: Notes::default(),
        }
    }

    /// Its buffer, and what counts it.
    pub(crate) fn parts(self) -> (Vec<u8>, Room<'a>) {
        (self.data, self.room)
    }

    /// The same for values of at most about `most` bytes.
    pub(crate) fn at_most(self, most: usize) -> Out<'a> {
        Out { most, ..self }
    }
}

impl Out<'_> {
    /// Makes room for `n` more bytes of this value, or refuses it:
    /// `54000` past a gigabyte, `53200` past the query's memory.
    pub(crate) fn reserve(&mut self, n: usize) -> Result<()> {
        if self.len().saturating_add(n) > self.most {
            return Err(too_long());
        }
        // As large as what is counted, which is a power of two: a buffer that doubled from
        // another size would hold up to twice that.
        let len = self.data.len();
        let room = (len + n).max(64).next_power_of_two();
        self.room.grow(room)?;
        self.data.reserve_exact(room - len);
        Ok(())
    }

    /// The buffer, with room for `n` more bytes.
    #[inline]
    pub(crate) fn spare(&mut self, n: usize) -> Result<&mut Vec<u8>> {
        if self.data.capacity() - self.data.len() < n {
            self.reserve(n)?;
        }
        Ok(&mut self.data)
    }

    /// Counts `bytes` that a function keeps beside its result.
    pub(crate) fn beside(&self, bytes: usize) -> Result<Option<Reservation>> {
        self.room.beside(bytes)
    }

    /// Forgets what is written.
    pub(crate) fn clear(&mut self) {
        self.data.clear();
        self.from = 0;
    }

    /// Begins the next value.
    pub(crate) fn begin(&mut self) {
        self.from = self.data.len();
    }

    /// This value's length so far.
    pub(crate) fn len(&self) -> usize {
        self.data.len() - self.from
    }

    /// Appends `b`, once there is room for it as [`Out::reserve`] says.
    #[inline]
    pub(crate) fn put(&mut self, b: &[u8]) -> Result<()> {
        self.spare(b.len())?.extend_from_slice(b);
        Ok(())
    }

    #[inline]
    pub(crate) fn byte(&mut self, b: u8) -> Result<()> {
        self.put(&[b])
    }

    pub(super) fn char(&mut self, c: char) -> Result<()> {
        self.put(c.encode_utf8(&mut [0; 4]).as_bytes())
    }

    /// This value's bytes so far.
    pub(crate) fn written(&mut self) -> &mut [u8] {
        &mut self.data[self.from..]
    }

    /// Where this value ends, with room in the budget for what is written.
    #[inline]
    pub(crate) fn end(&mut self) -> Result<u32> {
        if self.len() > LONGEST {
            return Err(too_long());
        }
        self.room.grow(self.data.len())?;
        offset(self.data.len())
    }

    /// Takes back all after the first `len` bytes of this value.
    pub(crate) fn cut(&mut self, len: usize) {
        self.data.truncate(self.from + len);
    }

    /// For functions that append to a buffer they have reserved room in.
    pub(crate) fn buffer(&mut self) -> &mut Vec<u8> {
        &mut self.data
    }
}

/// A kernel whose results are strings or `bytea`, each row's appended to
/// the result column's bytes.
pub(super) fn bytes(
    ty: TypeKind,
    args: &[Val<'_>],
    n: usize,
    sel: Sel<'_>,
    budget: Option<&MemoryBudget>,
    f: impl Fn(usize, &mut Out<'_>) -> Result<()>,
) -> Result<Val<'static>> {
    let validity = validity(args);
    let (offsets, out) = write_rows(n, sel, budget, |i, out| {
        if validity.as_ref().is_none_or(|v| v.get(i)) {
            f(i, out)?;
        }
        Ok(())
    })?;
    Ok(out.column(SqlType::of(ty), offsets, validity))
}

/// [`bytes`] for a function that is null on some values: `false`, with
/// nothing written.
pub(crate) fn some_bytes(
    ty: TypeKind,
    args: &[Val<'_>],
    n: usize,
    sel: Sel<'_>,
    budget: Option<&MemoryBudget>,
    f: impl Fn(usize, &mut Out<'_>) -> Result<bool>,
) -> Result<Val<'static>> {
    let mut valid = validity(args).unwrap_or_else(|| Bitmap::all_set(n));
    let (offsets, out) = write_rows(n, sel, budget, |i, out| {
        if valid.get(i) && !f(i, out)? {
            valid.set(i, false);
        }
        Ok(())
    })?;
    Ok(out.column(SqlType::of(ty), offsets, Some(valid)))
}

/// One row of [`some_bytes`].
pub(crate) fn one_or_null(
    ty: TypeKind,
    budget: Option<&MemoryBudget>,
    f: impl FnOnce(&mut Out<'_>) -> Result<bool>,
) -> Result<Datum> {
    let mut some = false;
    let value = one(ty, budget, |out| {
        some = f(out)?;
        Ok(())
    })?;
    Ok(if some { value } else { Datum::Null })
}

/// Has `f` write the string of each selected row; the others are empty.
#[inline]
pub(crate) fn write_rows<'a>(
    n: usize,
    sel: Sel<'_>,
    budget: Option<&'a MemoryBudget>,
    mut f: impl FnMut(usize, &mut Out<'a>) -> Result<()>,
) -> Result<(Vec<u32>, Out<'a>)> {
    let mut offsets = vec![0u32; n + 1];
    let mut out = Out::new(budget);
    let (mut next, mut res) = (0, Ok(()));
    sel.for_each(|i| {
        if res.is_err() {
            return;
        }
        // Rows skipped since the last one are empty.
        offsets[next + 1..=i].fill(out.data.len() as u32);
        out.from = out.data.len();
        next = i + 1;
        res = f(i, &mut out)
            .and_then(|()| out.end())
            .map(|end| offsets[next] = end);
    });
    res?;
    offsets[next + 1..].fill(out.data.len() as u32);
    Ok((offsets, out))
}

/// One row of [`bytes`].
pub(crate) fn one(
    ty: TypeKind,
    budget: Option<&MemoryBudget>,
    f: impl FnOnce(&mut Out<'_>) -> Result<()>,
) -> Result<Datum> {
    let mut out = Out::new(budget);
    f(&mut out)?;
    out.end()?;
    Ok(match ty {
        TypeKind::Bytea => Datum::Bytea(out.data.into()),
        TypeKind::Jsonb => Datum::Jsonb(out.data.into()),
        TypeKind::Inet | TypeKind::Cidr | TypeKind::Bit | TypeKind::Varbit | TypeKind::Vector => {
            Datum::Packed(ty, out.data.into())
        }
        k if search::is(k) => Datum::Packed(ty, out.data.into()),
        TypeKind::Array(_) => Datum::Array(out.data.into()),
        TypeKind::Json => Datum::Json(String::from_utf8_lossy(&out.data).into()),
        TypeKind::JsonPath => Datum::JsonPath(String::from_utf8_lossy(&out.data).into()),
        // Every function writes whole characters.
        _ => Datum::Text(String::from_utf8_lossy(&out.data).into()),
    })
}
