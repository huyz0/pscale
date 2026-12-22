//! `regexp.c`: the operators and functions of regular expressions.
//! Positions are counted in characters, and matching is done in bytes.

use pscale_regex::{Flags, Span};

use super::kernel::{Arg, Bool, Bpchar, Int4, Out, Reader, Ret, Text, bytes, fixed, one, validity};
use super::out::write_rows;
use super::string::{chars, each_char, skip};
use super::{Entry, Run};
use crate::bitmap::Bitmap;
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::eval::Env;
use crate::scalar::patterns::{Matches, matching};
use crate::types::{Datum, SqlType};

const ADVANCED: Flags = Flags::ADVANCED;
/// Entries as those of [`table`](super::table), whose bodies read the
/// `Env`. A body of `maybe` text says whether there is one.
macro_rules! regexes {
    ($($oid:literal $name:literal ($($a:ident: $k:ident),*) -> $kind:ident $r:ident
        |$env:ident $(, $out:ident)?| = $body:expr;)*) => {
        &[$(Entry {
            oid: $oid,
            name: $name,
            args: &[$(<$k as Arg>::KIND),*],
            ret: <$r as Arg>::KIND,
            stable: false,
            run: regexes!(@$kind ($($a: $k),*) $r |$env $(, $out)?| $body),
        },)*]
    };
    (@columns $args:ident $($a:ident: $k:ident),*) => {
        let mut each = $args.iter();
        $(let $a = Reader::<$k>::new(each.next().expect("an argument"));)*
        let _ = &mut each;
    };
    (@datums $args:ident $($a:ident: $k:ident),*) => {
        let mut each = $args.iter();
        $(let $a = <$k as Arg>::of(each.next().expect("an argument"));)*
        let _ = &mut each;
    };
    (@fixed ($($a:ident: $k:ident),*) $r:ident |$env:ident| $body:expr) => {
        Run::Strict(
            |args, n, sel, $env| {
                regexes!(@columns args $($a: $k),*);
                fixed::<$r>(args, n, sel, |i| {
                    $(let $a = $a.get(i);)*
                    $body
                })
            },
            |args, $env| {
                regexes!(@datums args $($a: $k),*);
                let v: Result<<$r as Ret>::Item> = $body;
                v.map(<$r as Ret>::datum)
            },
        )
    };
    (@text ($($a:ident: $k:ident),*) $r:ident |$env:ident, $out:ident| $body:expr) => {
        Run::Strict(
            |args, n, sel, $env| {
                regexes!(@columns args $($a: $k),*);
                bytes(<$r as Arg>::KIND, args, n, sel, $env.budget, |i, $out| {
                    $(let $a = $a.get(i);)*
                    $body
                })
            },
            |args, $env| {
                regexes!(@datums args $($a: $k),*);
                one(<$r as Arg>::KIND, $env.budget, |$out| $body)
            },
        )
    };
    (@maybe ($($a:ident: $k:ident),*) $r:ident |$env:ident, $out:ident| $body:expr) => {
        Run::Partial(
            |args, n, sel, $env| {
                regexes!(@columns args $($a: $k),*);
                let mut valid = validity(args).unwrap_or_else(|| Bitmap::all_set(n));
                let (offsets, out) = write_rows(n, sel, $env.budget, |i, $out| {
                    if valid.get(i) {
                        $(let $a = $a.get(i);)*
                        let found: Result<bool> = $body;
                        if !found? {
                            valid.set(i, false);
                        }
                    }
                    Ok(())
                })?;
                Ok(out.column(SqlType::of(<$r as Arg>::KIND), offsets, Some(valid)))
            },
            |args, $env| {
                regexes!(@datums args $($a: $k),*);
                let mut found = false;
                let text = one(<$r as Arg>::KIND, $env.budget, |$out| {
                    found = $body?;
                    Ok(())
                })?;
                Ok(if found { text } else { Datum::Null })
            },
        )
    };
}

pub(super) static TABLE: &[Entry] = regexes! {
    1238 "texticregexeq" (s: Text, p: Text) -> fixed Bool |env| = is_match(s, p, ADVANCED | Flags::ICASE, env);
    1239 "texticregexne" (s: Text, p: Text) -> fixed Bool |env| = is_match(s, p, ADVANCED | Flags::ICASE, env).map(|v| 1 - v);
    1254 "textregexeq" (s: Text, p: Text) -> fixed Bool |env| = is_match(s, p, ADVANCED, env);
    1256 "textregexne" (s: Text, p: Text) -> fixed Bool |env| = is_match(s, p, ADVANCED, env).map(|v| 1 - v);
    1656 "bpcharicregexeq" (s: Bpchar, p: Text) -> fixed Bool |env| = is_match(s, p, ADVANCED | Flags::ICASE, env);
    1657 "bpcharicregexne" (s: Bpchar, p: Text) -> fixed Bool |env| = is_match(s, p, ADVANCED | Flags::ICASE, env).map(|v| 1 - v);
    1658 "bpcharregexeq" (s: Bpchar, p: Text) -> fixed Bool |env| = is_match(s, p, ADVANCED, env);
    1659 "bpcharregexne" (s: Bpchar, p: Text) -> fixed Bool |env| = is_match(s, p, ADVANCED, env).map(|v| 1 - v);
    2073 "substring" (s: Text, p: Text) -> maybe Text |env, out| = substring(s, p, env, out);
    2284 "regexp_replace" (s: Text, p: Text, to: Text) -> text Text |env, out| =
        replace(s, p, to, (1, 1), ADVANCED, env, out);
    2285 "regexp_replace" (s: Text, p: Text, to: Text, options: Text) -> text Text |env, out| =
        replace_with(s, p, to, options, env, out);
    6251 "regexp_replace" (s: Text, p: Text, to: Text, start: Int4, n: Int4, options: Text)
        -> text Text |env, out| = replace_nth(s, p, to, (start, Some(n)), options, env, out);
    6252 "regexp_replace" (s: Text, p: Text, to: Text, start: Int4, n: Int4) -> text Text |env, out| =
        replace_nth(s, p, to, (start, Some(n)), b"", env, out);
    6253 "regexp_replace" (s: Text, p: Text, to: Text, start: Int4) -> text Text |env, out| =
        replace_nth(s, p, to, (start, None), b"", env, out);
    6254 "regexp_count" (s: Text, p: Text) -> fixed Int4 |env| = count(s, p, 1, b"", env);
    6255 "regexp_count" (s: Text, p: Text, start: Int4) -> fixed Int4 |env| = count(s, p, start, b"", env);
    6256 "regexp_count" (s: Text, p: Text, start: Int4, options: Text) -> fixed Int4 |env| =
        count(s, p, start, options, env);
    6257 "regexp_instr" (s: Text, p: Text) -> fixed Int4 |env| = position(s, p, Nth::FIRST, 0, b"", env);
    6258 "regexp_instr" (s: Text, p: Text, start: Int4) -> fixed Int4 |env| =
        position(s, p, Nth { start, ..Nth::FIRST }, 0, b"", env);
    6259 "regexp_instr" (s: Text, p: Text, start: Int4, n: Int4) -> fixed Int4 |env| =
        position(s, p, Nth { start, n, group: 0 }, 0, b"", env);
    6260 "regexp_instr" (s: Text, p: Text, start: Int4, n: Int4, end: Int4) -> fixed Int4 |env| =
        position(s, p, Nth { start, n, group: 0 }, end, b"", env);
    6261 "regexp_instr" (s: Text, p: Text, start: Int4, n: Int4, end: Int4, options: Text)
        -> fixed Int4 |env| = position(s, p, Nth { start, n, group: 0 }, end, options, env);
    6262 "regexp_instr"
        (s: Text, p: Text, start: Int4, n: Int4, end: Int4, options: Text, group: Int4)
        -> fixed Int4 |env| = position(s, p, Nth { start, n, group }, end, options, env);
    6263 "regexp_like" (s: Text, p: Text) -> fixed Bool |env| = is_match(s, p, ADVANCED, env);
    6264 "regexp_like" (s: Text, p: Text, options: Text) -> fixed Bool |env| =
        options_of(options, "regexp_like()").and_then(|flags| is_match(s, p, flags, env));
    6265 "regexp_substr" (s: Text, p: Text) -> maybe Text |env, out| =
        substr(s, p, Nth::FIRST, b"", env, out);
    6266 "regexp_substr" (s: Text, p: Text, start: Int4) -> maybe Text |env, out| =
        substr(s, p, Nth { start, ..Nth::FIRST }, b"", env, out);
    6267 "regexp_substr" (s: Text, p: Text, start: Int4, n: Int4) -> maybe Text |env, out| =
        substr(s, p, Nth { start, n, group: 0 }, b"", env, out);
    6268 "regexp_substr" (s: Text, p: Text, start: Int4, n: Int4, options: Text)
        -> maybe Text |env, out| = substr(s, p, Nth { start, n, group: 0 }, options, env, out);
    6269 "regexp_substr" (s: Text, p: Text, start: Int4, n: Int4, options: Text, group: Int4)
        -> maybe Text |env, out| = substr(s, p, Nth { start, n, group }, options, env, out);
};

/// Whether the pattern matches; nobody asks where.
fn is_match(s: &[u8], p: &[u8], flags: Flags, env: &Env<'_>) -> Result<u8> {
    matching(env, p, flags, s, |m| m.any()).map(u8::from)
}

fn invalid(message: String) -> ExecError {
    ExecError::new(SqlState::InvalidParameterValue, message)
}

fn wrong(parameter: &str, value: i32) -> ExecError {
    invalid(format!(
        "invalid value for parameter \"{parameter}\": {value}"
    ))
}

/// `parse_re_flags`: the flags that `options` stand for, and whether `g` is
/// one of them.
pub(crate) fn flags_of(options: &[u8]) -> Result<(Flags, bool)> {
    let (mut flags, mut global) = (ADVANCED, false);
    for c in each_char(options) {
        let (without, with) = match c {
            b"g" => {
                global = true;
                continue;
            }
            // `e` asks for an extended expression, but Postgres clears that
            // flag with those of an advanced one.
            b"b" | b"e" => (Flags::ADVANCED | Flags::QUOTE, Flags::BASIC),
            b"c" => (Flags::ICASE, Flags::BASIC),
            b"i" => (Flags::BASIC, Flags::ICASE),
            b"m" | b"n" => (Flags::BASIC, Flags::NEWLINE),
            b"p" => (Flags::NLANCH, Flags::NLSTOP),
            b"q" => (Flags::ADVANCED, Flags::QUOTE),
            b"s" => (Flags::NEWLINE, Flags::BASIC),
            b"t" => (Flags::EXPANDED, Flags::BASIC),
            b"w" => (Flags::NLSTOP, Flags::NLANCH),
            b"x" => (Flags::BASIC, Flags::EXPANDED),
            _ => return Err(no_option(c)),
        };
        flags.clear(without);
        flags.set(with);
    }
    Ok((flags, global))
}

fn no_option(c: &[u8]) -> ExecError {
    let c = String::from_utf8_lossy(c);
    invalid(format!("invalid regular expression option: \"{c}\""))
}

/// The flags of a function that has no use for `g`.
pub(crate) fn options_of(options: &[u8], function: &str) -> Result<Flags> {
    match flags_of(options)? {
        (_, true) => Err(invalid(format!(
            "{function} does not support the \"global\" option"
        ))),
        (flags, false) => Ok(flags),
    }
}

/// Where character `start`, counted from one, begins; there is a place
/// after the last, but none after that.
fn place(s: &[u8], start: i32) -> Option<usize> {
    let before = start as usize - 1;
    let at = skip(s, before);
    (at < s.len() || before <= s.len() && before <= chars(s) as usize).then_some(at)
}

/// Tells `f` each match from byte `from` on, and `groups` of its groups,
/// until it has enough. A match of nothing is followed by one from the
/// next character on.
pub(crate) fn each_match(
    m: &mut Matches<'_>,
    s: &[u8],
    mut from: usize,
    groups: usize,
    mut f: impl FnMut(&Matches<'_>, Span) -> Result<bool>,
) -> Result<()> {
    while let Some(span) = m.find(from, groups)? {
        if !f(m, span)? {
            break;
        }
        match after(s, span) {
            Some(next) => from = next,
            None => break,
        }
    }
    Ok(())
}

/// Where the search for the match after `span` begins, if there may be one.
pub(crate) fn after(s: &[u8], span: Span) -> Option<usize> {
    match span.start == span.end {
        true => each_char(&s[span.end..]).next().map(|c| span.end + c.len()),
        false => Some(span.end),
    }
}

/// `substring(s from p)`: the first group, or the match if there is none.
fn substring(s: &[u8], p: &[u8], env: &Env<'_>, out: &mut Out<'_>) -> Result<bool> {
    let found = matching(env, p, ADVANCED, s, |m| {
        let group = m.groups().min(1);
        m.find(0, group)?;
        Ok(m.group(group))
    })?;
    put(s, found, out)
}

fn put(s: &[u8], found: Option<Span>, out: &mut Out<'_>) -> Result<bool> {
    match found {
        Some(span) => out.put(&s[span.start..span.end]).map(|()| true),
        None => Ok(false),
    }
}

/// `regexp_count`
fn count(s: &[u8], p: &[u8], start: i32, options: &[u8], env: &Env<'_>) -> Result<i32> {
    if start <= 0 {
        return Err(wrong("start", start));
    }
    let flags = options_of(options, "regexp_count()")? | Flags::NOSUB;
    let Some(from) = place(s, start) else {
        // The pattern is read all the same.
        return matching(env, p, flags, s, |_| Ok(0));
    };
    matching(env, p, flags, s, |m| {
        let mut n = 0;
        each_match(m, s, from, 0, |_, _| {
            n += 1;
            Ok(true)
        })?;
        Ok(n)
    })
}

/// Which match a function is asked for.
#[derive(Clone, Copy)]
struct Nth {
    /// The character it begins at or after.
    start: i32,
    n: i32,
    /// The group of it, or `0` for all of it.
    group: i32,
}

impl Nth {
    const FIRST: Nth = Nth {
        start: 1,
        n: 1,
        group: 0,
    };

    /// Where it is, with `end` one of the function's parameters.
    fn find(
        self,
        (s, p): (&[u8], &[u8]),
        end: i32,
        (options, function): (&[u8], &str),
        env: &Env<'_>,
    ) -> Result<Option<Span>> {
        let Nth { start, n, group } = self;
        if start <= 0 {
            return Err(wrong("start", start));
        }
        if n <= 0 {
            return Err(wrong("n", n));
        }
        if !(0..=1).contains(&end) {
            return Err(wrong("endoption", end));
        }
        let Ok(group) = usize::try_from(group) else {
            return Err(wrong("subexpr", group));
        };
        let mut flags = options_of(options, function)?;
        if group == 0 {
            flags.set(Flags::NOSUB);
        }
        matching(env, p, flags, s, |m| {
            // A pattern without groups is its own first one.
            let group = match (group, m.groups()) {
                (1, 0) => 0,
                (g, groups) if g > groups && g > 0 => return Ok(None),
                (g, _) => g,
            };
            let Some(from) = place(s, start) else {
                return Ok(None);
            };
            let (mut left, mut found) = (n, None);
            each_match(m, s, from, group, |m, _| {
                left -= 1;
                if left == 0 {
                    found = m.group(group);
                }
                Ok(left > 0)
            })?;
            Ok(found)
        })
    }
}

/// `regexp_instr`
fn position(s: &[u8], p: &[u8], nth: Nth, end: i32, options: &[u8], env: &Env<'_>) -> Result<i32> {
    let found = nth.find((s, p), end, (options, "regexp_instr()"), env)?;
    Ok(found.map_or(0, |span| {
        1 + chars(&s[..if end == 1 { span.end } else { span.start }])
    }))
}

/// `regexp_substr`
fn substr(
    s: &[u8],
    p: &[u8],
    nth: Nth,
    options: &[u8],
    env: &Env<'_>,
    out: &mut Out<'_>,
) -> Result<bool> {
    let found = nth.find((s, p), 0, (options, "regexp_substr()"), env)?;
    put(s, found, out)
}

/// `regexp_replace` with options.
fn replace_with(
    s: &[u8],
    p: &[u8],
    to: &[u8],
    options: &[u8],
    env: &Env<'_>,
    out: &mut Out<'_>,
) -> Result<()> {
    if let Some(b'0'..=b'9') = options.first() {
        return Err(no_option(&options[..1]).with_hint(
            "If you meant to use regexp_replace() with a start parameter, cast the fourth \
             argument to integer explicitly.",
        ));
    }
    let (flags, all) = flags_of(options)?;
    replace(s, p, to, (1, i32::from(!all)), flags, env, out)
}

/// `regexp_replace` from character `start` on: match `n`, or all if it is 0.
fn replace_nth(
    s: &[u8],
    p: &[u8],
    to: &[u8],
    (start, n): (i32, Option<i32>),
    options: &[u8],
    env: &Env<'_>,
    out: &mut Out<'_>,
) -> Result<()> {
    if start <= 0 {
        return Err(wrong("start", start));
    }
    if let Some(n) = n.filter(|n| *n < 0) {
        return Err(wrong("n", n));
    }
    let (flags, all) = flags_of(options)?;
    let n = n.unwrap_or(i32::from(!all));
    replace(s, p, to, (start, n), flags, env, out)
}

/// `replace_text_regexp`
fn replace(
    s: &[u8],
    p: &[u8],
    to: &[u8],
    (start, n): (i32, i32),
    mut flags: Flags,
    env: &Env<'_>,
    out: &mut Out<'_>,
) -> Result<()> {
    let groups = groups_in(to);
    if groups == 0 {
        flags.set(Flags::NOSUB);
    }
    matching(env, p, flags, s, |m| {
        let groups = groups.min(m.groups());
        // What is before here is written.
        let (mut done, mut seen) = (0, 0);
        if let Some(from) = place(s, start) {
            each_match(m, s, from, groups, |m, span| {
                seen += 1;
                if n > 0 && seen != n {
                    return Ok(true);
                }
                out.put(&s[done..span.start])?;
                put_replacement(to, s, m, out)?;
                done = span.end;
                Ok(n == 0)
            })?;
        }
        out.put(&s[done..])
    })
}

/// The last group that `to` names as `\1` to `\9`.
fn groups_in(to: &[u8]) -> usize {
    let (mut most, mut rest) = (0, to);
    while let Some(at) = memchr::memchr(b'\\', rest) {
        let Some(c) = rest.get(at + 1) else { break };
        if let b'1'..=b'9' = c {
            most = most.max(usize::from(c - b'0'));
        }
        rest = &rest[at + 2..];
    }
    most
}

/// Writes `to` with what matched in place of its escapes.
fn put_replacement(to: &[u8], s: &[u8], m: &Matches<'_>, out: &mut Out<'_>) -> Result<()> {
    let mut rest = to;
    while let Some(at) = memchr::memchr(b'\\', rest) {
        out.put(&rest[..at])?;
        let group = match rest.get(at + 1) {
            Some(c @ b'1'..=b'9') => usize::from(c - b'0'),
            Some(b'&') => 0,
            c => {
                // Of two backslashes one is left; one alone is itself.
                out.byte(b'\\')?;
                rest = &rest[at + 1 + usize::from(c == Some(&b'\\'))..];
                continue;
            }
        };
        if group <= m.groups() {
            put(s, m.group(group), out)?;
        }
        rest = &rest[at + 2..];
    }
    out.put(rest)
}
