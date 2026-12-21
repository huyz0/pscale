//! The literal scanner of the plan cache's normalised tier: finds a statement's numeric and
//! string literals and hashes the text with each replaced by its value class, without
//! allocating. It covers the plain forms only; anything whose lexing it does not model exactly
//! (comments, `E''`, `B''`, `X''`, `U&''` and dollar quotes, parameters, numbers with a base
//! prefix or underscores, strings continued across a newline, more than one statement) makes it
//! give up, and the statement is cached by its exact text alone. A literal it finds but the
//! parser reads otherwise (the `5` of `-5`, whose constant starts at the minus) is pinned by the
//! entry, not trusted, so a scanner mistake costs a miss, never a wrong plan.

/// The most literals one statement is normalised over.
pub(crate) const MAX_LITERALS: usize = 64;

/// A literal's value class: part of the key, since the binder types each class differently.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Class {
    /// An integer that fits `int4`.
    Int4,
    /// An integer that fits `int8` but not `int4`.
    Int8,
    /// Any other number: a fraction, an exponent or beyond `int8`.
    Numeric,
    /// A quoted string, typed `unknown`.
    Str,
}

/// A literal: its byte range in the text and its class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Lit {
    pub start: u32,
    pub end: u32,
    pub class: Class,
}

/// A scanned statement: its literals and the hash of its normalised text.
pub(crate) struct Scan {
    pub lits: [Lit; MAX_LITERALS],
    pub len: usize,
    pub hash: u64,
}

impl Scan {
    pub(crate) fn lits(&self) -> &[Lit] {
        &self.lits[..self.len]
    }
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn mix(h: u64, b: u8) -> u64 {
    (h ^ u64::from(b)).wrapping_mul(FNV_PRIME)
}

fn ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

/// Scans `text`; `None` when it holds a form the scanner does not model.
pub(crate) fn scan(text: &str) -> Option<Scan> {
    let s = text.as_bytes();
    let mut out = Scan {
        lits: [Lit {
            start: 0,
            end: 0,
            class: Class::Str,
        }; MAX_LITERALS],
        len: 0,
        hash: FNV_OFFSET,
    };
    let mut h = FNV_OFFSET;
    let mut i = 0;
    let push = |out: &mut Scan, h: &mut u64, start: usize, end: usize, class: Class| {
        if out.len == MAX_LITERALS {
            return false;
        }
        out.lits[out.len] = Lit {
            start: start as u32,
            end: end as u32,
            class,
        };
        out.len += 1;
        *h = mix(mix(*h, 0), class as u8 + 1);
        true
    };
    if u32::try_from(s.len()).is_err() {
        return None;
    }
    while i < s.len() {
        let b = s[i];
        let prev_ident = i > 0 && ident(s[i - 1]);
        match b {
            b'-' if s.get(i + 1) == Some(&b'-') => return None,
            b'/' if s.get(i + 1) == Some(&b'*') => return None,
            b'$' if !prev_ident => return None,
            b'\'' => {
                // A prefix letter (E'', B'', X'', N'', U&'') or a typed literal glued to a
                // name: not modelled.
                if prev_ident || (i > 0 && s[i - 1] == b'&') {
                    return None;
                }
                let start = i;
                i += 1;
                loop {
                    match s.get(i) {
                        None => return None,
                        Some(b'\'') if s.get(i + 1) == Some(&b'\'') => i += 2,
                        Some(b'\'') => break,
                        Some(_) => i += 1,
                    }
                }
                i += 1;
                // Strings separated by whitespace holding a newline are one literal.
                let mut j = i;
                let mut newline = false;
                while let Some(&c) = s.get(j) {
                    if !c.is_ascii_whitespace() {
                        break;
                    }
                    newline |= c == b'\n' || c == b'\r';
                    j += 1;
                }
                if newline && s.get(j) == Some(&b'\'') {
                    return None;
                }
                if !push(&mut out, &mut h, start, i, Class::Str) {
                    return None;
                }
                continue;
            }
            b'"' => {
                h = mix(h, b);
                i += 1;
                loop {
                    match s.get(i) {
                        None => return None,
                        Some(b'"') if s.get(i + 1) == Some(&b'"') => {
                            h = mix(mix(h, b'"'), b'"');
                            i += 2;
                        }
                        Some(b'"') => break,
                        Some(&c) => {
                            h = mix(h, c);
                            i += 1;
                        }
                    }
                }
                h = mix(h, b'"');
                i += 1;
                continue;
            }
            b'0'..=b'9' | b'.' if !prev_ident => {
                let digit_first = b.is_ascii_digit();
                if !digit_first && !s.get(i + 1).is_some_and(u8::is_ascii_digit) {
                    h = mix(h, b);
                    i += 1;
                    continue;
                }
                let start = i;
                let mut fraction = false;
                while s.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
                if s.get(i) == Some(&b'.') && s.get(i + 1) != Some(&b'.') {
                    fraction = true;
                    i += 1;
                    while s.get(i).is_some_and(u8::is_ascii_digit) {
                        i += 1;
                    }
                }
                if matches!(s.get(i), Some(b'e' | b'E')) {
                    let mut j = i + 1;
                    if matches!(s.get(j), Some(b'+' | b'-')) {
                        j += 1;
                    }
                    if !s.get(j).is_some_and(u8::is_ascii_digit) {
                        return None;
                    }
                    while s.get(j).is_some_and(u8::is_ascii_digit) {
                        j += 1;
                    }
                    fraction = true;
                    i = j;
                }
                // `0x1f`, `1_000`, `1abc` and `1.2.3`: not modelled.
                if s.get(i).is_some_and(|&c| ident(c) || c == b'.') {
                    return None;
                }
                let class = if fraction {
                    Class::Numeric
                } else {
                    match text[start..i].parse::<i64>() {
                        Ok(v) if i32::try_from(v).is_ok() => Class::Int4,
                        Ok(_) => Class::Int8,
                        Err(_) => Class::Numeric,
                    }
                };
                if !push(&mut out, &mut h, start, i, class) {
                    return None;
                }
                continue;
            }
            b';' => {
                if s[i + 1..].iter().any(|c| !c.is_ascii_whitespace()) {
                    return None;
                }
                h = mix(h, b);
                i += 1;
                continue;
            }
            _ => {}
        }
        h = mix(h, b);
        i += 1;
    }
    out.hash = h;
    Some(out)
}

/// Whether `text`, scanned as `scan`, normalises to `template`: the same bytes outside the
/// literals, and literals of the same classes in the same places.
pub(crate) fn matches(text: &str, scan: &Scan, template: &Template) -> bool {
    if scan.len != template.lits.len() {
        return false;
    }
    let s = text.as_bytes();
    let mut at = 0usize;
    let mut t = 0usize;
    for (l, (gap, class)) in scan.lits().iter().zip(&template.lits) {
        let seg = &s[at..l.start as usize];
        if l.class != *class || seg.len() != *gap || template.text.get(t..t + gap) != Some(seg) {
            return false;
        }
        t += gap;
        at = l.end as usize;
    }
    template.text.get(t..) == Some(&s[at..])
}

/// A normalised statement: its text outside the literals, and for each literal the length of
/// the text before it (since the previous one) and its class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Template {
    pub text: Vec<u8>,
    pub lits: Vec<(usize, Class)>,
}

impl Template {
    pub(crate) fn new(text: &str, scan: &Scan) -> Template {
        let s = text.as_bytes();
        let mut out = Template {
            text: Vec::with_capacity(s.len()),
            lits: Vec::with_capacity(scan.len),
        };
        let mut at = 0;
        for l in scan.lits() {
            out.text.extend_from_slice(&s[at..l.start as usize]);
            out.lits.push((l.start as usize - at, l.class));
            at = l.end as usize;
        }
        out.text.extend_from_slice(&s[at..]);
        out
    }

    /// Bytes held, for the cache's bound.
    pub(crate) fn bytes(&self) -> usize {
        self.text.capacity() + self.lits.capacity() * std::mem::size_of::<(usize, Class)>()
    }
}

/// A string literal's value: its text between the quotes with each `''` read as one quote.
pub(crate) fn unquote(lit: &str) -> String {
    lit[1..lit.len() - 1].replace("''", "'")
}

#[cfg(test)]
#[path = "scan_tests.rs"]
mod tests;
