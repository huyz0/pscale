//! `jsonb_out` and `escape_json`.

use crate::error::Result;
use crate::func::kernel::Out;
use crate::types::jsonb::{Around, Item, JsonbRef, Place, Shape, Tag};

use super::lex::is_plain;

/// What a byte of a string is written as behind a backslash; 0 as itself,
/// `u` as its code.
const ESCAPE: [u8; 256] = {
    let mut t = [0; 256];
    let mut i = 0;
    while i < 0x20 {
        t[i] = b'u';
        i += 1;
    }
    t[8] = b'b';
    t[12] = b'f';
    t[b'\n' as usize] = b'n';
    t[b'\r' as usize] = b'r';
    t[b'\t' as usize] = b't';
    t[b'"' as usize] = b'"';
    t[b'\\' as usize] = b'\\';
    t
};

/// Appends a string in quotes, with the escapes JSON needs.
#[inline]
pub(crate) fn print_string(s: &[u8], out: &mut Out<'_>) -> Result<()> {
    let to = out.spare(s.len() + 2)?;
    to.push(b'"');
    if !is_plain(s) {
        print_part(s, out)?;
        return out.byte(b'"');
    }
    to.extend_from_slice(s);
    to.push(b'"');
    Ok(())
}

/// Appends a part of a string, without its quotes.
pub(super) fn print_part(s: &[u8], out: &mut Out<'_>) -> Result<()> {
    let mut from = 0;
    for (i, &c) in s.iter().enumerate() {
        let escape = ESCAPE[usize::from(c)];
        if escape == 0 {
            continue;
        }
        out.put(&s[from..i])?;
        from = i + 1;
        out.put(&[b'\\', escape])?;
        if escape == b'u' {
            let digit = |d: u8| char::from_digit(d.into(), 16).map_or(b'0', |c| c as u8);
            out.put(&[b'0', b'0', digit(c >> 4), digit(c & 15)])?;
        }
    }
    out.put(&s[from..])
}

/// Appends a scalar.
#[inline]
pub(super) fn print_scalar(item: Item<'_>, out: &mut Out<'_>) -> Result<()> {
    match item.tag {
        Tag::Null => out.put(b"null"),
        Tag::True => out.put(b"true"),
        Tag::False => out.put(b"false"),
        Tag::String => print_string(item.bytes, out),
        _ => {
            if let Some(n) = item.number() {
                n.print(out.spare(n.printed())?);
            }
            Ok(())
        }
    }
}

/// A line break and four blanks for each container around.
fn indent(depth: usize, out: &mut Out<'_>) -> Result<()> {
    let to = out.spare(1 + 4 * depth)?;
    to.push(b'\n');
    to.extend(std::iter::repeat_n(b' ', 4 * depth));
    Ok(())
}

/// `JsonbToCString`, or with `pretty` `JsonbToCStringIndent`.
pub(crate) fn print(of: JsonbRef<'_>, pretty: bool, out: &mut Out<'_>) -> Result<()> {
    if let Some(item) = of.scalar() {
        return print_scalar(item, out);
    }
    let mut around = Around::default();
    let mut at = Place::new(of);
    out.byte(bracket(at.shape(), b"[{"))?;
    loop {
        if at.is_last() {
            if pretty {
                indent(around.len(), out)?;
            }
            out.byte(bracket(at.shape(), b"]}"))?;
            match around.pop() {
                Some(outer) => at = outer,
                None => return Ok(()),
            }
            continue;
        }
        if !at.is_first() {
            out.put(if pretty { b"," } else { b", " })?;
        }
        if pretty {
            indent(around.len() + 1, out)?;
        }
        if at.shape() == Shape::Object {
            print_string(at.key(), out)?;
            out.put(b": ")?;
        }
        let item = at.value();
        match item.container() {
            None => print_scalar(item, out)?,
            Some(of) => {
                around.push(std::mem::replace(&mut at, Place::new(of)));
                out.byte(bracket(at.shape(), b"[{"))?;
            }
        }
    }
}

/// An array's or an object's.
#[inline]
pub(super) fn bracket(shape: Shape, of: &[u8; 2]) -> u8 {
    of[usize::from(shape == Shape::Object)]
}
