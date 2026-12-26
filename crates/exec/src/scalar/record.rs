//! Records as text (`record_out`).

use super::Style;
use super::array::{is_space, item_text};
use crate::error::Result;
use crate::eval::room::Room;
use crate::func::kernel::{LONGEST, too_long};
use crate::memory::MemoryBudget;
use crate::types::record::RecordRef;

/// The bytes for which a field is written in quotes.
const QUOTED: [bool; 256] = {
    let mut quoted = [false; 256];
    let mut b = 0;
    while b < 256 {
        quoted[b] = matches!(b as u8, b'"' | b'\\' | b'(' | b')' | b',') || is_space(b as u8);
        b += 1;
    }
    quoted
};

/// Whether a field is written in quotes.
fn needs_quotes(text: &[u8]) -> bool {
    // No branch for each byte: they are few, and seldom one of these.
    text.is_empty() || text.iter().fold(false, |q, b| q | QUOTED[usize::from(*b)])
}

/// Appends a record as text; fails past the longest value, or once it is more than `budget` has.
pub(crate) fn print(
    r: &RecordRef<'_>,
    style: &Style,
    budget: Option<&MemoryBudget>,
    out: &mut String,
) -> Result<()> {
    let mut room = Room::new(budget);
    let start = out.len();
    room.fit(r.text_len())?;
    out.reserve(r.text_len());
    out.push('(');
    for (i, (kind, value)) in r.items().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let Some(b) = value else { continue };
        let from = out.len();
        item_text(kind, b, style, budget, out)?;
        let text = &out.as_bytes()[from..];
        if !kind.is_integer() && needs_quotes(text) {
            let special = memchr::memchr2(b'"', b'\\', text).map(|at| from + at);
            let text = special.map(|at| out.split_off(at));
            out.insert(from, '"');
            for c in text.iter().flat_map(|t| t.chars()) {
                if matches!(c, '"' | '\\') {
                    out.push(c);
                }
                out.push(c);
            }
            out.push('"');
        }
        if out.len() - start > LONGEST {
            return Err(too_long());
        }
        room.fit(out.len() - start)?;
    }
    out.push(')');
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::SqlState;
    use crate::types::TypeKind;
    use crate::types::record::Shape;

    fn made(kinds: &[TypeKind], fields: &[Option<&[u8]>]) -> Vec<u8> {
        let shape = Shape::new(kinds.iter().map(|k| ("f", *k)));
        let mut out = Vec::new();
        let done: std::result::Result<(), std::convert::Infallible> = shape.write(fields, |b| {
            out.extend_from_slice(b);
            Ok(())
        });
        done.unwrap();
        out
    }

    fn text(b: &[u8], budget: Option<&MemoryBudget>) -> Result<String> {
        let mut out = String::from("before ");
        print(&RecordRef::of(b), &Style::default(), budget, &mut out)?;
        Ok(out)
    }

    #[test]
    fn a_field_is_quoted_where_it_would_be_read_otherwise() {
        let texts = [
            ("a", "a"),
            ("", "\"\""),
            ("a b", "\"a b\""),
            ("\u{b}", "\"\u{b}\""),
            ("(", "\"(\""),
            (")", "\")\""),
            (",", "\",\""),
            ("é{}'", "é{}'"),
            ("é\"\\é", "\"é\"\"\\\\é\""),
        ];
        let kinds = [TypeKind::Text; 9];
        let b = made(&kinds, &texts.map(|(t, _)| Some(t.as_bytes())));
        let want = texts.map(|(_, w)| w).join(",");
        assert_eq!(text(&b, None).unwrap(), format!("before ({want})"));
        let one = (-7i32).to_le_bytes();
        let b = made(
            &[TypeKind::Int4, TypeKind::Text, TypeKind::Text],
            &[Some(&one), None, None],
        );
        assert_eq!(text(&b, None).unwrap(), "before (-7,,)");
        assert_eq!(text(&made(&[], &[]), None).unwrap(), "before ()");
    }

    #[test]
    fn a_long_text_takes_its_memory_from_the_budget() {
        let long = "a b".repeat(50_000);
        let b = made(&[TypeKind::Text; 2], &[Some(long.as_bytes()); 2]);
        let refused = text(&b, Some(&MemoryBudget::new(200_000))).unwrap_err();
        assert_eq!(refused.state, SqlState::OutOfMemory);
        assert!(text(&b, Some(&MemoryBudget::new(1_000_000))).is_ok());
    }
}
