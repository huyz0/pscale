//! Arrays as text (`array_out`).

use super::is_space;
use crate::error::Result;
use crate::eval::room::Room;
use crate::func::kernel::{LONGEST, Out, too_long};
use crate::memory::MemoryBudget;
use crate::scalar::bits::Bits;
use crate::scalar::bytes::format_bytea;
use crate::scalar::json::{self, jsonb_out};
use crate::scalar::jsonpath::jsonpath_out;
use crate::scalar::text::int_text;
use crate::scalar::{Style, ops, record};
use crate::types::TypeKind;
use crate::types::array::{ArrayRef, MAX_DIMS};
use crate::types::packed::{self, le};
use crate::types::record::RecordRef;

/// Whether an element is written in quotes: where it would be read as
/// another, or as more than one.
fn needs_quotes(text: &[u8]) -> bool {
    let special = |b: &u8| matches!(b, b'"' | b'\\' | b'{' | b'}' | b',') || is_space(*b);
    text.is_empty() || text.iter().any(special) || text.eq_ignore_ascii_case(b"null")
}

/// `array_out` and `jsonb_out` within bounds. An array's text may be a thousand times as long
/// as the array, as that of numbers with many digits after the point is, so
/// it is counted element by element while it is written.
pub struct Printer<'b> {
    room: Room<'b>,
    /// The length of the text when the room was last asked for more.
    counted: usize,
    most: usize,
}

/// How many bytes are written before they are counted.
const UNCOUNTED: usize = 4096;

impl<'b> Printer<'b> {
    /// One whose texts take their memory from `budget` for as long as it is
    /// there, and are at most as long as any value.
    pub fn new(budget: Option<&'b MemoryBudget>) -> Printer<'b> {
        Printer {
            room: Room::new(budget),
            counted: 0,
            most: LONGEST,
        }
    }

    /// Counts `len` bytes that are written elsewhere, or fails as [`Printer::print`] does.
    pub fn count(&mut self, len: usize) -> Result<()> {
        if u32::try_from(len).is_err() {
            return Err(too_long());
        }
        self.room.fit(len)
    }

    /// Appends values of `jsonb` or `jsonpath` as text, each behind `before`, to `data`, and
    /// where each ends to `ends`; a row that is empty is a null. Fails as
    /// [`Printer::print`] does.
    pub fn documents<'x>(
        &mut self,
        kind: TypeKind,
        rows: impl Iterator<Item = &'x [u8]>,
        before: &[u8],
        (ends, data): (&mut Vec<u32>, &mut Vec<u8>),
    ) -> Result<()> {
        let room = std::mem::replace(&mut self.room, Room::new(None));
        let mut out = Out::over(std::mem::take(data), room);
        let done = json::documents(kind, rows, before, ends, &mut out);
        (*data, self.room) = out.parts();
        done
    }

    /// Appends a record as text (`record_out`), as [`Printer::print`] does an array.
    pub fn record(&mut self, r: &RecordRef<'_>, style: &Style, out: &mut String) -> Result<()> {
        record::print(r, style, self.room.budget(), out)?;
        self.room.fit(out.len())
    }

    /// Appends an array as text. Fails with `54000` past the longest value,
    /// or with `53200` once all of `out` is more than the budget has.
    pub fn print(&mut self, a: &ArrayRef<'_>, style: &Style, out: &mut String) -> Result<()> {
        let from = out.len();
        let longest = from.saturating_add(self.most);
        let mut next = longest.min(self.counted + UNCOUNTED);
        let budget = self.room.budget();
        write(a, style, budget, out, &mut |len| {
            if len <= next {
                return Ok(());
            }
            if len > longest {
                return Err(too_long());
            }
            self.room.grow(len)?;
            self.counted = len;
            next = longest.min(len + UNCOUNTED);
            Ok(())
        })
    }
}

/// `array_out`: appends an array as text, or its beginning, if there is
/// more than `most` bytes of it.
pub fn output(a: &ArrayRef<'_>, style: &Style, most: usize, out: &mut String) {
    let mut printer = Printer {
        room: Room::new(None),
        counted: 0,
        most,
    };
    // What does not fit is left out, as said.
    let _ = printer.print(a, style, out);
}

#[inline]
fn write(
    a: &ArrayRef<'_>,
    style: &Style,
    budget: Option<&MemoryBudget>,
    out: &mut String,
    check: &mut impl FnMut(usize) -> Result<()>,
) -> Result<()> {
    if a.len() == 0 {
        out.push_str("{}");
        return Ok(());
    }
    let mut buf = [0; 20];
    if a.dims().any(|d| d.lower != 1) {
        for d in a.dims() {
            for (open, v) in [('[', d.lower), (':', d.upper())] {
                out.push(open);
                out.push_str(int_text(v.into(), &mut buf));
            }
            out.push(']');
        }
        out.push('=');
    }
    // How many elements each brace of a level spans, the innermost last.
    let mut spans = [1; MAX_DIMS];
    let ndim = a.ndim();
    for (i, d) in a.dims().enumerate() {
        spans[..=i].iter_mut().for_each(|s| *s *= d.len as usize);
    }
    let spans = &spans[..ndim];
    let braces = |i: usize| spans.iter().filter(|s| i.is_multiple_of(**s)).count();
    for i in 0..=a.len() {
        let closed = if i == 0 || (ndim == 1 && i < a.len()) {
            0
        } else {
            braces(i)
        };
        for _ in 0..closed {
            out.push('}');
        }
        if i == a.len() {
            break;
        }
        if i > 0 {
            out.push(',');
        }
        let opened = if i == 0 { ndim } else { closed };
        for _ in 0..opened {
            out.push('{');
        }
        check(out.len())?;
        let from = out.len();
        let Some(b) = a.item(i) else {
            out.push_str("NULL");
            continue;
        };
        item_text(a.element(), b, style, budget, out)?;
        if a.element().is_integer() || !needs_quotes(&out.as_bytes()[from..]) {
            continue;
        }
        if memchr::memchr2(b'"', b'\\', &out.as_bytes()[from..]).is_none() {
            out.insert(from, '"');
            out.push('"');
            continue;
        }
        let text = out.split_off(from);
        out.push('"');
        for c in text.chars() {
            if matches!(c, '"' | '\\') {
                out.push('\\');
            }
            out.push(c);
        }
        out.push('"');
    }
    check(out.len())
}

/// Appends the text a packed element prints as.
pub(crate) fn item_text(
    kind: TypeKind,
    b: &[u8],
    style: &Style,
    budget: Option<&MemoryBudget>,
    out: &mut String,
) -> Result<()> {
    let int = match kind {
        TypeKind::Int2 => i16::from_le_bytes(le(b)).into(),
        TypeKind::Int4 => i32::from_le_bytes(le(b)).into(),
        TypeKind::Int8 => i64::from_le_bytes(le(b)),
        TypeKind::Text | TypeKind::Bpchar => {
            out.push_str(&String::from_utf8_lossy(b));
            return Ok(());
        }
        TypeKind::Bytea => {
            format_bytea(b, style.bytea, out);
            return Ok(());
        }
        TypeKind::Jsonb => return jsonb_out(b, budget, out),
        TypeKind::JsonPath => return jsonpath_out(b, budget, out),
        TypeKind::Bit | TypeKind::Varbit => return Bits::of(b).print(budget, out),
        TypeKind::Record => return record::print(&RecordRef::of(b), style, budget, out),
        TypeKind::Array(_) => return Printer::new(budget).print(&ArrayRef::of(b), style, out),
        _ => {
            ops::output(&packed::unpack(kind, b), style, out);
            return Ok(());
        }
    };
    out.push_str(int_text(int, &mut [0; 20]));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::SqlState;
    use crate::types::array::{Dim, build};
    use crate::types::{Datum, TypeKind};

    #[test]
    fn a_text_past_the_longest_is_refused_and_a_part_of_it_can_be_had() {
        let each = |i: usize| Ok::<_, crate::error::ExecError>(Datum::Int4(i as i32));
        let bytes = build(TypeKind::Int4, &[Dim { len: 5, lower: 1 }], each).unwrap();
        let a = ArrayRef::new(&bytes).unwrap();
        let style = Style::default();
        let mut printer = Printer::new(None);
        for (most, fits) in [(11, true), (10, false)] {
            printer.most = most;
            // What is there already is not counted as its own.
            let mut out = String::from("before ");
            let done = printer.print(&a, &style, &mut out);
            assert_eq!(done.is_ok(), fits);
            if let Err(e) = done {
                assert_eq!(e.state, SqlState::ProgramLimitExceeded);
            }
        }
        let mut out = String::new();
        output(&a, &style, 4, &mut out);
        assert_eq!(out, "{0,1,");
    }
}
