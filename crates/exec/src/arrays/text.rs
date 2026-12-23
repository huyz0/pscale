//! Between arrays and texts whose parts stand apart.

use pscale_regex::Flags;

use super::call::{Arg, Cx, Sink, array};
use crate::error::Result;
use crate::func::{format_array, regex};
use crate::scalar::array::item_text;
use crate::scalar::bytes::bytea_parts;
use crate::scalar::patterns::{Matches, matching};
use crate::types::TypeKind;
use crate::types::array::{ArrayRef, ArrayWriter, Dim};

/// `array_to_string`: the elements' texts with the second argument between
/// them; a null is the third, or left out without one.
pub(super) fn join(cx: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let [Some(a), Some(by), null @ ..] = args else {
        return Ok(false);
    };
    let a = ArrayRef::of(a);
    let null = null.first().copied().flatten();
    let mut first = true;
    for i in 0..a.len() {
        let item = a.item(i);
        if item.is_none() && null.is_none() {
            continue;
        }
        if !first {
            out.out.put(by)?;
        }
        first = false;
        match (item, null) {
            (None, null) => out.out.put(null.unwrap_or_default())?,
            (Some(b), _) if a.element().is_string() => out.out.put(b)?,
            (Some(b), _) if a.element() == TypeKind::Bytea => {
                let to = &mut *out.out;
                bytea_parts(b, cx.env.style.bytea, out.text, |t| to.put(t.as_bytes()))?;
            }
            (Some(b), _) => {
                out.text.clear();
                item_text(a.element(), b, cx.env.style, cx.env.budget, out.text)?;
                out.out.put(out.text.as_bytes())?;
            }
        }
    }
    Ok(true)
}

/// `num_nulls (VARIADIC a)`, or `num_nonnulls`.
pub(super) fn count(a: Arg<'_>, nulls: bool, out: &mut Sink<'_, '_>) -> Result<bool> {
    let a = array(a);
    let n = (0..a.len()).filter(|i| a.is_null(*i) == nulls).count();
    out.int(Some(n as i32))
}

/// `format (f, VARIADIC a)`: without an array, as without values.
pub(super) fn format(cx: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let values = args[1].map(ArrayRef::of);
    format_array(args[0], values, cx.env.style, out.out)
}

/// `string_to_array`: the parts of a text between those that are the second
/// argument, or its characters if that is null; a part that is the third is
/// null.
pub(super) fn split(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let Some(text) = args[0] else {
        return Ok(false);
    };
    let null = args.get(2).copied().flatten();
    let (writer, data) = out.array(text.len())?;
    let mut part = |b: &[u8]| match null == Some(b) {
        true => writer.null(data),
        false => writer.push(Some(b), data),
    };
    match args[1] {
        _ if text.is_empty() => {}
        Some([]) => part(text)?,
        Some(by) => {
            let mut rest = text;
            while let Some(at) = find(rest, by) {
                part(&rest[..at])?;
                rest = &rest[at + by.len()..];
            }
            part(rest)?;
        }
        None => {
            // A character ends where another starts.
            let starts = |b: &u8| b & 0xC0 != 0x80;
            let mut rest = text;
            while let Some(more) = rest.get(1..) {
                let len = 1 + more.iter().position(starts).unwrap_or(more.len());
                part(&rest[..len])?;
                rest = &rest[len..];
            }
        }
    }
    let len = writer.len() as i32;
    out.finish(&[Dim { len, lower: 1 }])
}

/// Where `what`, which is not empty, is first in `text`.
fn find(text: &[u8], what: &[u8]) -> Option<usize> {
    let (first, rest) = what.split_first()?;
    let mut from = 0;
    loop {
        let at = from + memchr::memchr(*first, &text[from..])?;
        if text[at + 1..].starts_with(rest) {
            return Some(at);
        }
        from = at + 1;
    }
}

/// The kind of what [`split`] makes.
pub(super) const TEXTS: Option<TypeKind> = TypeKind::Text.array();

/// The flags of a function's options, which may be left out.
fn options(given: Option<&Arg<'_>>, function: &str) -> Result<Flags> {
    regex::options_of(given.copied().flatten().unwrap_or_default(), function)
}

/// `regexp_match`: the groups of the first match, or all of it if the
/// pattern has none.
pub(super) fn first_match(cx: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let (s, p) = (bytes(args[0]), bytes(args[1]));
    let flags = options(args.get(2), "regexp_match()").map_err(|e| {
        match e.message.contains("\"global\"") {
            true => e.with_hint("Use the regexp_matches function instead."),
            false => e,
        }
    })?;
    matching(cx.env, p, flags, s, |m| {
        let groups = m.groups();
        let Some(whole) = m.find(0, groups)? else {
            return Ok(false);
        };
        let (writer, data) = out.array(whole.end - whole.start)?;
        push_groups(m, s, writer, data)?;
        let len = writer.len() as i32;
        out.finish(&[Dim { len, lower: 1 }])
    })
}

/// The groups of the last match in `s`, or all of it without any.
pub(crate) fn push_groups(
    m: &Matches<'_>,
    s: &[u8],
    writer: &mut ArrayWriter<'_>,
    data: &mut Vec<u8>,
) -> Result<()> {
    let groups = m.groups();
    (groups.min(1)..=groups)
        .try_for_each(|n| writer.push(m.group(n).map(|g| &s[g.start..g.end]), data))
}

/// `regexp_split_to_array`: the parts of a text between the matches. One of
/// nothing does not count at either end, nor right after another.
pub(super) fn split_matches(cx: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let (s, p) = (bytes(args[0]), bytes(args[1]));
    let flags = options(args.get(2), "regexp_split_to_array()")? | Flags::NOSUB;
    matching(cx.env, p, flags, s, |m| {
        let (writer, data) = out.array(s.len())?;
        let (mut done, mut last) = (0, 0);
        regex::each_match(m, s, 0, 0, |_, span| {
            if span.start < s.len() && span.end > last {
                writer.push(Some(&s[done..span.start]), data)?;
                done = span.end;
            }
            last = span.end;
            Ok(true)
        })?;
        writer.push(Some(&s[done..]), data)?;
        let len = writer.len() as i32;
        out.finish(&[Dim { len, lower: 1 }])
    })
}

/// An argument that is not null.
fn bytes<'a>(a: Arg<'a>) -> &'a [u8] {
    a.unwrap_or_default()
}
