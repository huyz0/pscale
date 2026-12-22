//! `oracle_compat.c` and the string half of `varlena.c`: functions on
//! `text`, as UTF-8 bytes. Case follows the `C` locale, as `lower` and
//! `upper` do: only ASCII letters have it.

use memchr::memmem;

use super::any::{push_ident, push_literal};
use super::kernel::{Bool, Bpchar, Int4, Out, Text, too_long};
use super::table;
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::ops::int_out_of_range;
use crate::types::{TypeKind, bpchar_trim};

table! {
    1620 "ascii" (s: Text) -> Int4 = Ok(first_char(s).map_or(0, |c| c as i32));
    1811 "bit_length" (s: Text) -> Int4 = bits(s.len());
    884 "btrim" (s: Text, set: Text) -> Text |out| = put(trim(s, set, true, true), out);
    885 "btrim" (s: Text) -> Text |out| = put(trim(s, b" ", true, true), out);
    1372 "char_length" (s: Bpchar) -> Int4 = Ok(chars(bpchar_trim(s)));
    1381 "char_length" (s: Text) -> Int4 = Ok(chars(s));
    1367 "character_length" (s: Bpchar) -> Int4 = Ok(chars(bpchar_trim(s)));
    1369 "character_length" (s: Text) -> Int4 = Ok(chars(s));
    1621 "chr" (n: Int4) -> Text |out| = chr(n, out);
    872 "initcap" (s: Text) -> Text |out| = initcap(s, out);
    3060 "left" (s: Text, n: Int4) -> Text |out| = put(&s[..left(s, n)], out);
    1317 "length" (s: Text) -> Int4 = Ok(chars(s));
    1318 "length" (s: Bpchar) -> Int4 = Ok(chars(bpchar_trim(s)));
    870 "lower" (s: Text) -> Text |out| = mapped(s, out, <[u8]>::make_ascii_lowercase);
    873 "lpad" (s: Text, n: Int4, fill: Text) -> Text |out| = pad(s, n, fill, true, out);
    879 "lpad" (s: Text, n: Int4) -> Text |out| = pad(s, n, b" ", true, out);
    875 "ltrim" (s: Text, set: Text) -> Text |out| = put(trim(s, set, true, false), out);
    881 "ltrim" (s: Text) -> Text |out| = put(trim(s, b" ", true, false), out);
    1374 "octet_length" (s: Text) -> Int4 = Ok(s.len() as i32);
    1375 "octet_length" (s: Bpchar) -> Int4 = Ok(s.len() as i32);
    1404 "overlay" (s: Text, with: Text, from: Int4, n: Int4) -> Text |out| = overlay(s, with, from, n, out);
    1405 "overlay" (s: Text, with: Text, from: Int4) -> Text |out| = overlay(s, with, from, chars(with), out);
    849 "position" (s: Text, find: Text) -> Int4 = Ok(position(s, find));
    1282 "quote_ident" (s: Text) -> Text |out| = push_ident(s, out);
    1283 "quote_literal" (s: Text) -> Text |out| = push_literal(s, out);
    1622 "repeat" (s: Text, n: Int4) -> Text |out| = repeat(s, n, out);
    2087 "replace" (s: Text, from: Text, to: Text) -> Text |out| = replace(s, from, to, out);
    3062 "reverse" (s: Text) -> Text |out| = reverse(s, out);
    3061 "right" (s: Text, n: Int4) -> Text |out| = put(right(s, n), out);
    874 "rpad" (s: Text, n: Int4, fill: Text) -> Text |out| = pad(s, n, fill, false, out);
    880 "rpad" (s: Text, n: Int4) -> Text |out| = pad(s, n, b" ", false, out);
    876 "rtrim" (s: Text, set: Text) -> Text |out| = put(trim(s, set, false, true), out);
    882 "rtrim" (s: Text) -> Text |out| = put(trim(s, b" ", false, true), out);
    2088 "split_part" (s: Text, by: Text, n: Int4) -> Text |out| = split_part(s, by, n).and_then(|p| put(p, out));
    3696 "starts_with" (s: Text, prefix: Text) -> Bool = Ok(s.starts_with(prefix).into());
    868 "strpos" (s: Text, find: Text) -> Int4 = Ok(position(s, find));
    877 "substr" (s: Text, from: Int4, n: Int4) -> Text |out| = put(substring(s, from, Some(n))?, out);
    883 "substr" (s: Text, from: Int4) -> Text |out| = put(substring(s, from, None)?, out);
    936 "substring" (s: Text, from: Int4, n: Int4) -> Text |out| = put(substring(s, from, Some(n))?, out);
    937 "substring" (s: Text, from: Int4) -> Text |out| = put(substring(s, from, None)?, out);
    878 "translate" (s: Text, from: Text, to: Text) -> Text |out| = translate(s, from, to, out);
    6198 "unistr" (s: Text) -> Text |out| = unistr(s, out);
    871 "upper" (s: Text) -> Text |out| = mapped(s, out, <[u8]>::make_ascii_uppercase);
}

/// Writes the whole result.
pub(super) fn put(s: &[u8], out: &mut Out<'_>) -> Result<()> {
    out.put(s)
}

/// The length in bits.
pub(super) fn bits(bytes: usize) -> Result<i32> {
    i32::try_from(8 * bytes as u64).map_err(|_| int_out_of_range(TypeKind::Int4))
}

/// A set of characters no longer than this is searched from its start;
/// the time for a longer one would grow with both texts.
const FEW: usize = 32;

/// Whether a UTF-8 byte starts a character.
#[inline]
fn leads(b: u8) -> bool {
    b & 0xC0 != 0x80
}

/// How many characters: the bytes that start one, eight at a time.
#[inline]
pub(super) fn chars(s: &[u8]) -> i32 {
    let (words, rest) = s.as_chunks::<8>();
    let later: u32 = words
        .iter()
        .map(|w| {
            // The bytes `10xxxxxx`.
            let w = u64::from_ne_bytes(*w);
            (w & !(w << 1) & 0x8080_8080_8080_8080).count_ones()
        })
        .sum();
    let rest = rest.iter().filter(|b| leads(**b)).count();
    (8 * words.len() + rest) as i32 - later as i32
}

/// Where `find` first is in `s`. Building a searcher costs more than
/// looking for the first byte in a short text.
fn search(s: &[u8], find: &[u8]) -> Option<usize> {
    const SHORT: usize = 256;
    let Some(&first) = find.first() else {
        return Some(0);
    };
    if s.len() > SHORT {
        return memmem::find(s, find);
    }
    let last = s.len().checked_sub(find.len())?;
    memchr::memchr_iter(first, &s[..=last]).find(|&at| s[at..].starts_with(find))
}

/// Where the character after the first `n` starts; the end if there is
/// none.
fn skip(s: &[u8], n: usize) -> usize {
    if s.len() <= n {
        return s.len();
    }
    if s[..n].is_ascii() && leads(s[n]) {
        return n;
    }
    let mut starts = s.iter().enumerate().filter(|&(_, &b)| leads(b));
    starts.nth(n).map_or(s.len(), |(i, _)| i)
}

/// The bytes of the character `s` starts with.
fn width(s: &[u8]) -> usize {
    1 + s[1..].iter().take_while(|&&b| !leads(b)).count()
}

/// Each character's bytes.
fn each_char(mut s: &[u8]) -> impl Iterator<Item = &[u8]> {
    std::iter::from_fn(move || {
        let (c, rest) = s.split_at_checked(if s.is_empty() { 1 } else { width(s) })?;
        s = rest;
        Some(c)
    })
}

fn first_char(s: &[u8]) -> Option<char> {
    let c = each_char(s).next()?;
    std::str::from_utf8(c).ok()?.chars().next()
}

fn negative_length() -> ExecError {
    ExecError::new(
        SqlState::SubstringError,
        "negative substring length not allowed",
    )
}

/// The range `substring(.. from .. for ..)` names of `len` units: a start
/// below one counts, as if there were units before the first.
pub(super) fn slice(from: i32, count: Option<i32>) -> Result<(usize, Option<usize>)> {
    let start = from.max(1);
    let take = match count {
        None => None,
        Some(n) if n < 0 => return Err(negative_length()),
        Some(n) => from
            .checked_add(n)
            .map(|end| usize::try_from(end.max(start) - start).unwrap_or(0)),
    };
    Ok(((start - 1) as usize, take))
}

fn substring(s: &[u8], from: i32, count: Option<i32>) -> Result<&[u8]> {
    let (start, take) = slice(from, count)?;
    let s = &s[skip(s, start)..];
    Ok(match take {
        None => s,
        Some(n) => &s[..skip(s, n)],
    })
}

/// Where `left(s, n)` ends.
fn left(s: &[u8], n: i32) -> usize {
    let n = if n < 0 { chars(s).saturating_add(n) } else { n };
    skip(s, usize::try_from(n).unwrap_or(0))
}

fn right(s: &[u8], n: i32) -> &[u8] {
    let n = if n < 0 {
        n.saturating_neg()
    } else {
        chars(s) - n
    };
    &s[skip(s, usize::try_from(n).unwrap_or(0))..]
}

/// `s` without the characters of `set` at its ends.
fn trim<'a>(mut s: &'a [u8], set: &[u8], start: bool, end: bool) -> &'a [u8] {
    if let ([only], true) = (set, set.is_ascii()) {
        while let (true, Some((b, rest))) = (start, s.split_first()) {
            if b != only {
                break;
            }
            s = rest;
        }
        while let (true, Some((b, rest))) = (end, s.split_last()) {
            if b != only {
                break;
            }
            s = rest;
        }
        return s;
    }
    let sorted = (set.len() > FEW).then(|| {
        let mut all: Vec<&[u8]> = each_char(set).collect();
        all.sort_unstable();
        all
    });
    let trims = |c: &[u8]| match &sorted {
        Some(all) => all.binary_search(&c).is_ok(),
        None => each_char(set).any(|t| t == c),
    };
    while start && !s.is_empty() && trims(&s[..width(s)]) {
        s = &s[width(s)..];
    }
    while end && !s.is_empty() {
        let last = s.iter().rposition(|&b| leads(b)).unwrap_or(0);
        if !trims(&s[last..]) {
            break;
        }
        s = &s[..last];
    }
    s
}

/// Copies `s` and changes the copy in place.
fn mapped(s: &[u8], out: &mut Out<'_>, f: impl Fn(&mut [u8])) -> Result<()> {
    out.put(s)?;
    f(out.written());
    Ok(())
}

fn initcap(s: &[u8], out: &mut Out<'_>) -> Result<()> {
    out.put(s)?;
    let mut inside = false;
    for b in out.written() {
        if inside {
            b.make_ascii_lowercase();
        } else {
            b.make_ascii_uppercase();
        }
        inside = b.is_ascii_alphanumeric();
    }
    Ok(())
}

fn chr(n: i32, out: &mut Out<'_>) -> Result<()> {
    let bad = |m: String| Err(ExecError::new(SqlState::ProgramLimitExceeded, m));
    match u32::try_from(n) {
        Err(_) => Err(ExecError::new(
            SqlState::InvalidParameterValue,
            "character number must be positive",
        )),
        Ok(0) => bad("null character not permitted".into()),
        Ok(n) if n > 0x10_FFFF => bad(format!("requested character too large for encoding: {n}")),
        Ok(n) => match char::from_u32(n) {
            Some(c) => out.char(c),
            None => bad(format!("requested character not valid for encoding: {n}")),
        },
    }
}

/// `lpad` and `rpad`: `s` cut to `n` characters, or filled up to them.
fn pad(s: &[u8], n: i32, fill: &[u8], before: bool, out: &mut Out<'_>) -> Result<()> {
    let n = usize::try_from(n).unwrap_or(0);
    let len = (chars(s) as usize).min(n);
    let n = if fill.is_empty() { len } else { n };
    // Postgres makes room for characters of four bytes.
    if n * 4 + 4 > 0x3FFF_FFFF {
        return Err(too_long());
    }
    let s = &s[..skip(s, len)];
    let missing = n - len;
    let whole = missing.checked_div(chars(fill) as usize).unwrap_or(0);
    let part = &fill[..skip(fill, missing - whole * chars(fill) as usize)];
    out.reserve(s.len() + whole * fill.len() + part.len())?;
    if !before {
        out.put(s)?;
    }
    for _ in 0..whole {
        out.put(fill)?;
    }
    out.put(part)?;
    if before {
        out.put(s)?;
    }
    Ok(())
}

fn repeat(s: &[u8], n: i32, out: &mut Out<'_>) -> Result<()> {
    let n = usize::try_from(n).unwrap_or(0);
    let len = s.len().saturating_mul(n);
    out.reserve(len)?;
    if len == 0 {
        return Ok(());
    }
    // What is there is copied behind itself, twice as much each time.
    let to = out.buffer();
    let from = to.len();
    to.extend_from_slice(s);
    while to.len() < from + len {
        let more = (to.len() - from).min(from + len - to.len());
        to.extend_from_within(from..from + more);
    }
    Ok(())
}

fn overlay(s: &[u8], with: &[u8], from: i32, n: i32, out: &mut Out<'_>) -> Result<()> {
    if from <= 0 {
        return Err(negative_length());
    }
    let after = from
        .checked_add(n)
        .ok_or_else(|| int_out_of_range(TypeKind::Int4))?;
    out.put(substring(s, 1, Some(from - 1))?)?;
    out.put(with)?;
    put(substring(s, after, None)?, out)
}

/// The first place of `find` in `s`, from one; zero if there is none.
fn position(s: &[u8], find: &[u8]) -> i32 {
    search(s, find).map_or(0, |at| chars(&s[..at]) + 1)
}

fn replace(s: &[u8], from: &[u8], to: &[u8], out: &mut Out<'_>) -> Result<()> {
    if from.is_empty() {
        return put(s, out);
    }
    let mut rest = s;
    while let Some(at) = search(rest, from) {
        out.reserve(at + to.len())?;
        out.put(&rest[..at])?;
        out.put(to)?;
        rest = &rest[at + from.len()..];
    }
    put(rest, out)
}

fn reverse(s: &[u8], out: &mut Out<'_>) -> Result<()> {
    out.put(s)?;
    let to = out.written();
    if s.is_ascii() {
        to.reverse();
        return Ok(());
    }
    let mut end = to.len();
    for c in each_char(s) {
        to[end - c.len()..end].copy_from_slice(c);
        end -= c.len();
    }
    Ok(())
}

fn split_part<'a>(s: &'a [u8], by: &[u8], n: i32) -> Result<&'a [u8]> {
    if n == 0 {
        return Err(ExecError::new(
            SqlState::InvalidParameterValue,
            "field position must not be zero",
        ));
    }
    if s.is_empty() {
        return Ok(b"");
    }
    if by.is_empty() {
        return Ok(if matches!(n, -1 | 1) { s } else { b"" });
    }
    // Overlapping separators split from the left, whichever end counts.
    let fields = if n < 0 {
        memmem::find_iter(s, by).count() as i64 + 1
    } else {
        0
    };
    let nth = if n < 0 {
        fields + i64::from(n)
    } else {
        i64::from(n) - 1
    };
    let Ok(nth) = usize::try_from(nth) else {
        return Ok(b"");
    };
    let mut rest = s;
    for _ in 0..nth {
        match search(rest, by) {
            Some(at) => rest = &rest[at + by.len()..],
            None => return Ok(b""),
        }
    }
    Ok(&rest[..search(rest, by).unwrap_or(rest.len())])
}

fn translate(s: &[u8], from: &[u8], to: &[u8], out: &mut Out<'_>) -> Result<()> {
    if from.len() > FEW {
        let mut to = each_char(to);
        let mut pairs: Vec<(&[u8], &[u8])> = each_char(from)
            .map(|c| (c, to.next().unwrap_or_default()))
            .collect();
        // Stable, so the first place of a repeated character stays first.
        pairs.sort_by_key(|p| p.0);
        pairs.dedup_by_key(|p| p.0);
        for c in each_char(s) {
            out.put(match pairs.binary_search_by_key(&c, |p| p.0) {
                Ok(i) => pairs[i].1,
                Err(_) => c,
            })?;
        }
        return Ok(());
    }
    if from.is_ascii() && to.is_ascii() {
        // The first place of a repeated character counts.
        for &b in s {
            match from.iter().position(|f| *f == b) {
                None => out.byte(b)?,
                Some(i) => out.put(to.get(i..=i).unwrap_or_default())?,
            }
        }
        return Ok(());
    }
    for c in each_char(s) {
        match each_char(from).position(|f| f == c) {
            None => out.put(c)?,
            Some(i) => out.put(each_char(to).nth(i).unwrap_or_default())?,
        }
    }
    Ok(())
}

/// `\XXXX`, `\+XXXXXX`, `\uXXXX` and `\UXXXXXXXX` as characters, pairs of
/// surrogates as one.
fn unistr(mut s: &[u8], out: &mut Out<'_>) -> Result<()> {
    let syntax = |m: String| ExecError::new(SqlState::InvalidParameterValue, m);
    let pair = || ExecError::new(SqlState::SyntaxError, "invalid Unicode surrogate pair");
    let mut first: Option<u32> = None;
    while let Some((&b, rest)) = s.split_first() {
        if b != b'\\' {
            if first.is_some() {
                return Err(pair());
            }
            out.byte(b)?;
            s = rest;
            continue;
        }
        if let [b'\\', tail @ ..] = rest {
            if first.is_some() {
                return Err(pair());
            }
            out.byte(b'\\')?;
            s = tail;
            continue;
        }
        let forms: [(&[u8], usize); 4] = [(b"", 4), (b"u", 4), (b"+", 6), (b"U", 8)];
        let read = forms.iter().find_map(|&(mark, n)| {
            let digits = rest.strip_prefix(mark)?.get(..n)?;
            let text = std::str::from_utf8(digits).ok()?;
            if !digits.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            Some((u32::from_str_radix(text, 16).ok()?, mark.len() + n))
        });
        let Some((code, len)) = read else {
            return Err(
                ExecError::new(SqlState::SyntaxError, "invalid Unicode escape").with_hint(
                    "Unicode escapes must be \\XXXX, \\+XXXXXX, \\uXXXX, or \\UXXXXXXXX.",
                ),
            );
        };
        s = &rest[len..];
        if code == 0 || code > 0x10_FFFF {
            return Err(syntax(format!("invalid Unicode code point: {code:04X}")));
        }
        match (first.take(), code) {
            (Some(high), 0xDC00..=0xDFFF) => {
                let c = 0x1_0000 + ((high & 0x3FF) << 10) + (code & 0x3FF);
                out.char(char::from_u32(c).ok_or_else(pair)?)?;
            }
            (None, 0xD800..=0xDBFF) => first = Some(code),
            (None, _) => out.char(char::from_u32(code).ok_or_else(pair)?)?,
            _ => return Err(pair()),
        }
    }
    if first.is_some() {
        return Err(pair());
    }
    Ok(())
}
