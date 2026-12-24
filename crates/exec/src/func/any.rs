//! Functions of values of any type: `concat`, `format`, counting nulls,
//! and quoting.

use std::sync::LazyLock;

use super::cell::{AnyText, Cell};
use super::kernel::Out;
use super::string::{chars, put};
use super::{Entry, Run};
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::bits::Bits;
use crate::scalar::eval::Env;
use crate::scalar::{Style, array, json, jsonpath, ops};
use crate::types::array::ArrayRef;
use crate::types::{Datum, SqlType, TypeKind};

/// A function that writes a text, `stable` where it prints values of any
/// type, as the session's settings say.
const fn text(oid: u32, name: &'static str, args: &'static [TypeKind], f: AnyText) -> Entry {
    Entry {
        oid,
        name,
        args,
        ret: TypeKind::Text,
        // `quote_nullable` takes text alone.
        stable: oid != QUOTE_NULLABLE,
        run: Run::Any(f),
    }
}

const fn count(oid: u32, name: &'static str, nulls: bool) -> Entry {
    Entry {
        oid,
        name,
        args: &[],
        ret: TypeKind::Int4,
        stable: false,
        run: Run::Count(nulls),
    }
}

const QUOTE_NULLABLE: u32 = 1289;

pub(super) static TABLE: &[Entry] = &[
    count(438, "num_nulls", true),
    count(440, "num_nonnulls", false),
    text(
        QUOTE_NULLABLE,
        "quote_nullable",
        &[TypeKind::Text],
        quote_nullable,
    ),
    text(3058, "concat", &[], |args, style, out| {
        join(b"", args, style, out)
    }),
    text(
        3059,
        "concat_ws",
        &[TypeKind::Text],
        |args, style, out| match args {
            [Cell::Text(by), args @ ..] => join(by, args, style, out),
            _ => Ok(false),
        },
    ),
    text(3539, "format", &[TypeKind::Text], format),
    text(3540, "format", &[TypeKind::Text], format),
];

/// The arguments that are not null, with `by` between them.
fn join(by: &[u8], args: &[Cell<'_>], style: &Style, out: &mut Out<'_>) -> Result<bool> {
    let mut first = true;
    for v in args.iter().filter(|v| !v.is_null()) {
        if !first {
            out.put(by)?;
        }
        first = false;
        out.print(v, style)?;
    }
    Ok(true)
}

fn quote_nullable(args: &[Cell<'_>], _: &Style, out: &mut Out<'_>) -> Result<bool> {
    match args {
        [Cell::Text(s)] => push_literal(s, out)?,
        _ => out.put(b"NULL")?,
    }
    Ok(true)
}

/// `quote_literal`: in quotes, and as an `E` string where it has a
/// backslash.
pub(super) fn push_literal(s: &[u8], out: &mut Out<'_>) -> Result<()> {
    out.reserve(2 * s.len() + 3)?;
    let out = out.buffer();
    if s.contains(&b'\\') {
        out.push(b'E');
    }
    out.push(b'\'');
    let mut rest = s;
    while let Some(at) = memchr::memchr2(b'\'', b'\\', rest) {
        out.extend_from_slice(&rest[..=at]);
        out.push(rest[at]);
        rest = &rest[at + 1..];
    }
    out.extend_from_slice(rest);
    out.push(b'\'');
    Ok(())
}

/// The keywords that are not free to use as names, by their first letter.
static KEYWORDS: LazyLock<[Vec<&[u8]>; 26]> = LazyLock::new(|| {
    let mut by_letter = [const { Vec::new() }; 26];
    for k in include_str!("keywords.txt").lines().map(str::as_bytes) {
        by_letter[usize::from(k[0] - b'a')].push(k);
    }
    by_letter
});

fn is_keyword(s: &[u8]) -> bool {
    let first = s.first().map_or(0, |b| b.wrapping_sub(b'a'));
    KEYWORDS
        .get(usize::from(first))
        .is_some_and(|all| all.contains(&s))
}

/// Whether `s` is a name without quotes.
fn is_plain(s: &[u8]) -> bool {
    matches!(s, [b'a'..=b'z' | b'_', ..])
        && s.iter()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
        && !is_keyword(s)
}

/// `quote_identifier`, for a message.
pub fn quote_ident(name: &str) -> String {
    match is_plain(name.as_bytes()) {
        true => name.to_string(),
        false => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

/// `quote_identifier`: in double quotes unless it is a name without them.
pub(super) fn push_ident(s: &[u8], out: &mut Out<'_>) -> Result<()> {
    if is_plain(s) {
        return out.put(s);
    }
    out.reserve(2 * s.len() + 2)?;
    let out = out.buffer();
    out.push(b'"');
    for &b in s {
        if b == b'"' {
            out.push(b);
        }
        out.push(b);
    }
    out.push(b'"');
    Ok(())
}

fn invalid(message: impl Into<String>) -> ExecError {
    ExecError::new(SqlState::InvalidParameterValue, message)
}

/// What is left of a format string, inside a specifier: running out of it
/// is an error.
struct Specifier<'a>(&'a str);

const PERCENT_HINT: &str = "For a single \"%\" use \"%%\".";

impl<'a> Specifier<'a> {
    fn new(s: &'a str) -> Result<Specifier<'a>> {
        if s.is_empty() {
            return Err(invalid("unterminated format() type specifier").with_hint(PERCENT_HINT));
        }
        Ok(Specifier(s))
    }

    /// Whether the next character is this one; if so it is passed.
    fn take(&mut self, c: char) -> Result<bool> {
        let Some(rest) = self.0.strip_prefix(c) else {
            return Ok(false);
        };
        *self = Specifier::new(rest)?;
        Ok(true)
    }

    fn digits(&mut self) -> Result<Option<i32>> {
        let end = self.0.bytes().take_while(u8::is_ascii_digit).count();
        if end == 0 {
            return Ok(None);
        }
        let n = self.0[..end].parse().map_err(|_| number_out_of_range())?;
        *self = Specifier::new(&self.0[end..])?;
        Ok(Some(n))
    }
}

fn number_out_of_range() -> ExecError {
    ExecError::new(SqlState::NumericValueOutOfRange, "number is out of range")
}

/// An argument's position: not zero.
fn position(n: i32) -> Result<usize> {
    if n == 0 {
        return Err(invalid(
            "format specifies argument 0, but arguments are numbered from 1",
        ));
    }
    Ok(n as usize)
}

/// How wide a conversion is.
enum Width {
    Fixed(i32),
    /// An argument says; `None` is the next one.
    Argument(Option<usize>),
}

/// `text_format`: `%s`, `%I` and `%L`, with positions and widths.
fn format(args: &[Cell<'_>], style: &Style, out: &mut Out<'_>) -> Result<bool> {
    let [Cell::Text(format), ..] = args else {
        return Ok(false);
    };
    let mut rest = std::str::from_utf8(format).expect("text is UTF-8");
    let mut next = 1;
    let mut value = |at: Option<usize>| {
        let at = at.unwrap_or(next);
        next = at + 1;
        args.get(at)
            .ok_or_else(|| invalid("too few arguments for format()"))
    };
    while let Some(at) = memchr::memchr(b'%', rest.as_bytes()) {
        out.put(&rest.as_bytes()[..at])?;
        let after = &rest[at + 1..];
        let mut spec = Specifier::new(after)?;
        if let Some(tail) = after.strip_prefix('%') {
            out.byte(b'%')?;
            rest = tail;
            continue;
        }
        let (at, left, width) = parse(&mut spec)?;
        let kind = spec.0.chars().next().unwrap_or_default();
        if !matches!(kind, 's' | 'I' | 'L') {
            let message = format!("unrecognized format() type specifier \"{kind}\"");
            return Err(invalid(message).with_hint(PERCENT_HINT));
        }
        let width = match width {
            Width::Fixed(n) => n,
            Width::Argument(at) => as_width(value(at)?, style)?,
        };
        convert(kind, value(at)?, left, width, style, out)?;
        rest = &spec.0[1..];
    }
    put(rest.as_bytes(), out)?;
    Ok(true)
}

/// `format` of the elements of an array.
pub(crate) fn format_array(
    text: Option<&[u8]>,
    values: Option<ArrayRef<'_>>,
    style: &Style,
    out: &mut Out<'_>,
) -> Result<bool> {
    let n = values.map_or(0, |a| a.len());
    let _held = out.beside((n + 1) * size_of::<Cell<'_>>())?;
    let mut args = Vec::with_capacity(n + 1);
    args.push(text.map_or(Cell::Null, Cell::Text));
    args.extend(values.into_iter().flat_map(|a| {
        (0..n).map(move |i| match (a.item(i), a.element()) {
            (None, _) => Cell::Null,
            (Some(b), TypeKind::Bpchar) => Cell::Bpchar(b),
            (Some(b), k) if k.is_string() => Cell::Text(b),
            _ => Cell::Other(a.datum(i)),
        })
    }));
    format(&args, style, out)
}

/// `[position$][-][width]`: the position, whether to align left, and the
/// width.
fn parse(spec: &mut Specifier<'_>) -> Result<(Option<usize>, bool, Width)> {
    let mut at = None;
    if let Some(n) = spec.digits()? {
        if !spec.0.starts_with('$') {
            return Ok((None, false, Width::Fixed(n)));
        }
        at = Some(position(n)?);
        spec.take('$')?;
    }
    let mut left = false;
    while spec.take('-')? {
        left = true;
    }
    if !spec.take('*')? {
        let n = spec.digits()?.unwrap_or(0);
        return Ok((at, left, Width::Fixed(n)));
    }
    let Some(n) = spec.digits()? else {
        return Ok((at, left, Width::Argument(None)));
    };
    if !spec.0.starts_with('$') {
        return Err(invalid("width argument position must be ended by \"$\""));
    }
    let n = position(n)?;
    spec.take('$')?;
    Ok((at, left, Width::Argument(Some(n))))
}

/// A width given as an argument; other types than integers are read as text.
fn as_width(v: &Cell<'_>, style: &Style) -> Result<i32> {
    /// About how much of a long text is looked at.
    const MOST: usize = 1 << 20;
    let mut text = String::new();
    match v {
        Cell::Null => return Ok(0),
        Cell::Other(Datum::Int4(n)) => return Ok(*n),
        Cell::Other(Datum::Int2(n)) => return Ok((*n).into()),
        // No array is a number, whatever is behind its first elements.
        Cell::Other(Datum::Array(b)) => {
            array::output(&ArrayRef::of(b), style, MOST, &mut text);
        }
        // Nor is a document or a path that is so long as text.
        Cell::Other(Datum::Jsonb(b)) => json::output(b, MOST, &mut text),
        Cell::Other(Datum::JsonPath(p)) => jsonpath::output(p, MOST, &mut text),
        // Many zeros before a number do not change it, and more digits than this are none.
        Cell::Other(Datum::Packed(TypeKind::Bit | TypeKind::Varbit, b)) => {
            let bits = Bits::of(b);
            match bits.len() > MOST {
                true => {
                    text.push('0');
                    bits.after_zeros().first(MOST).write(&mut text);
                }
                false => bits.write(&mut text),
            }
        }
        Cell::Other(d) => ops::output(d, style, &mut text),
        Cell::Text(s) | Cell::Bpchar(s) => text.push_str(&String::from_utf8_lossy(s)),
    }
    match ops::cast(&Datum::Text(text.into()), SqlType::INT4, &Env::default())? {
        Datum::Int4(n) => Ok(n),
        other => unreachable!("{other:?} is no integer"),
    }
}

/// One conversion, padded with blanks to `width` characters.
fn convert(
    kind: char,
    v: &Cell<'_>,
    left: bool,
    width: i32,
    style: &Style,
    out: &mut Out<'_>,
) -> Result<()> {
    let from = out.len();
    match (kind, v) {
        ('I', Cell::Null) => {
            return Err(ExecError::new(
                SqlState::NullValueNotAllowed,
                "null values cannot be formatted as an SQL identifier",
            ));
        }
        ('L', Cell::Null) => out.put(b"NULL")?,
        ('I', _) => out.with_text(v, style, |out, s| push_ident(s, out))?,
        ('L', Cell::Other(Datum::Int2(_) | Datum::Int4(_) | Datum::Int8(_))) => {
            out.byte(b'\'')?;
            out.print(v, style)?;
            out.byte(b'\'')?;
        }
        ('L', _) => out.with_text(v, style, |out, s| push_literal(s, out))?,
        _ => out.print(v, style)?,
    }
    if width == 0 {
        return Ok(());
    }
    let left = left || width < 0;
    let width = width.checked_abs().ok_or_else(number_out_of_range)?;
    let blanks = usize::try_from(width.saturating_sub(chars(&out.written()[from..]))).unwrap_or(0);
    out.reserve(blanks)?;
    let end = out.buffer().len() + blanks;
    out.buffer().resize(end, b' ');
    if !left {
        out.written()[from..].rotate_right(blanks);
    }
    Ok(())
}
