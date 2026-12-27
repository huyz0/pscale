//! The literal scanner of the plan cache's normalised tier: finds a statement's numeric and
//! string literals and hashes the text with each replaced by its value class, without
//! allocating. It covers the plain forms only; anything whose lexing it does not model exactly
//! (comments, `E''`, `B''`, `X''`, `U&''` and dollar quotes, numbers with a base
//! prefix or underscores, strings continued across a newline, more than one statement) makes it
//! give up, and the statement is cached by its exact text alone. A literal it finds but the
//! parser reads otherwise (the `5` of `-5`, whose constant starts at the minus) is pinned by the
//! entry, not trusted, so a scanner mistake costs a miss, never a wrong plan.

use std::sync::Arc;

/// The most literals one statement is normalised over.
pub(crate) const MAX_LITERALS: usize = 16_384;

/// Those of a statement that is not long, which take no allocation.
const FEW: usize = 64;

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
    few: [Lit; FEW],
    /// All of them, if they are more than few: many rows to insert, a long list.
    many: Vec<Lit>,
    pub len: usize,
    pub hash: u64,
}

impl Scan {
    pub(crate) fn lits(&self) -> &[Lit] {
        match self.len {
            0..=FEW => &self.few[..self.len],
            _ => &self.many,
        }
    }

    /// Adds `l`; false if there are too many.
    fn push(&mut self, l: Lit) -> bool {
        match self.len {
            0..FEW => self.few[self.len] = l,
            MAX_LITERALS => return false,
            _ => {
                if self.len == FEW {
                    self.many.clear();
                    self.many.extend_from_slice(&self.few);
                }
                self.many.push(l);
            }
        }
        self.len += 1;
        true
    }
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn mix(h: u64, b: u8) -> u64 {
    (h ^ u64::from(b)).wrapping_mul(FNV_PRIME)
}

const fn ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

/// The bytes the scanner looks at; every other byte is hashed as it is.
const SPECIAL: [bool; 256] = {
    let mut t = [false; 256];
    let mut b = 0;
    while b < 256 {
        let c = b as u8;
        t[b] = matches!(
            c,
            b'-' | b'/' | b'$' | b'\'' | b'"' | b'0'..=b'9' | b'.' | b';'
        );
        b += 1;
    }
    t
};

/// [`ident`] by table.
const IDENT: [bool; 256] = {
    let mut t = [false; 256];
    let mut b = 0;
    while b < 256 {
        t[b] = ident(b as u8);
        b += 1;
    }
    t
};

impl Scan {
    /// No literals yet.
    pub(crate) const EMPTY: Scan = Scan {
        few: [Lit {
            start: 0,
            end: 0,
            class: Class::Str,
        }; FEW],
        many: Vec::new(),
        len: 0,
        hash: FNV_OFFSET,
    };
}

/// Scans `text`; `None` when it holds a form the scanner does not model.
#[cfg(test)]
pub(crate) fn scan(text: &str) -> Option<Scan> {
    let mut out = Scan::EMPTY;
    scan_into(text, &mut out).then_some(out)
}

/// Scans `text` into `out`, in place (a scan is too large to move cheaply); false when it
/// holds a form the scanner does not model.
pub(crate) fn scan_into(text: &str, out: &mut Scan) -> bool {
    out.len = 0;
    match scan_hash(text, out) {
        Some(h) => {
            out.hash = h;
            true
        }
        None => false,
    }
}

fn scan_hash(text: &str, out: &mut Scan) -> Option<u64> {
    let s = text.as_bytes();
    let mut h = FNV_OFFSET;
    let mut i = 0;
    let push = |out: &mut Scan, h: &mut u64, start: usize, end: usize, class: Class| {
        let added = out.push(Lit {
            start: start as u32,
            end: end as u32,
            class,
        });
        *h = mix(mix(*h, 0), class as u8 + 1);
        added
    };
    if u32::try_from(s.len()).is_err() {
        return None;
    }
    while i < s.len() {
        // Plain bytes, the most of any statement, are only hashed.
        while let Some(&b) = s.get(i)
            && !SPECIAL[usize::from(b)]
        {
            h = mix(h, b);
            i += 1;
        }
        let Some(&b) = s.get(i) else { break };
        let prev_ident = i > 0 && IDENT[usize::from(s[i - 1])];
        match b {
            b'-' if s.get(i + 1) == Some(&b'-') => return None,
            b'/' if s.get(i + 1) == Some(&b'*') => return None,
            // A parameter is part of the words; a dollar quote is not modelled.
            b'$' if !prev_ident && !s.get(i + 1).is_some_and(u8::is_ascii_digit) => return None,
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
                if !push(out, &mut h, start, i, Class::Str) {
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
                if !push(out, &mut h, start, i, class) {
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
    Some(h)
}

/// Whether `text`, scanned as `scan`, normalises as the template of `own`, its entry's text:
/// the same bytes outside the literals, and literals of the same classes in the same places.
pub(crate) fn matches(text: &str, scan: &Scan, own: &str, template: &Template) -> bool {
    if scan.len != template.lits.len() {
        return false;
    }
    let (s, o) = (text.as_bytes(), own.as_bytes());
    let (mut at, mut ot) = (0usize, 0usize);
    for (l, (m, _)) in scan.lits().iter().zip(&template.lits) {
        if l.class != m.class || s[at..l.start as usize] != o[ot..m.start as usize] {
            return false;
        }
        at = l.end as usize;
        ot = m.end as usize;
    }
    s[at..] == o[ot..]
}

/// What a literal of a template-tier entry is: the slot it supplies, or pinned to its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    /// Supplies a slot of the plan.
    Slot,
    /// Must read as the entry's text does.
    Pinned,
}

/// A normalised statement: the scanner's literals in its own text, each with its role. The
/// text outside them is the entry's text, so a template holds no copy of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Template {
    pub lits: Vec<(Lit, Role)>,
    /// The literal that supplies each slot.
    pub slots: Arc<[u32]>,
}

impl Template {
    /// Every literal of `scan` pinned.
    pub(crate) fn new(scan: &Scan) -> Template {
        Template {
            lits: scan.lits().iter().map(|&l| (l, Role::Pinned)).collect(),
            slots: Arc::default(),
        }
    }

    /// Bytes held, for the cache's bound.
    pub(crate) fn bytes(&self) -> usize {
        self.lits.capacity() * std::mem::size_of::<(Lit, Role)>()
            + std::mem::size_of_val(&*self.slots)
    }
}

/// `text` with each literal of `template` left out, one byte in its place, and the template of that.
pub(crate) fn words(text: &str, template: &Template) -> (Box<str>, Template) {
    let mut words = String::with_capacity(text.len());
    let mut lits = Vec::with_capacity(template.lits.len());
    let mut at = 0;
    for (l, role) in &template.lits {
        words.push_str(&text[at..l.start as usize]);
        at = l.end as usize;
        let start = words.len() as u32;
        words.push('?');
        let end = start + 1;
        lits.push((Lit { start, end, ..*l }, *role));
    }
    words.push_str(&text[at..]);
    let slots = Arc::clone(&template.slots);
    (words.into(), Template { lits, slots })
}

/// A string literal's value: its text between the quotes with each `''` read as one quote.
pub(crate) fn unquote(lit: &str) -> String {
    lit[1..lit.len() - 1].replace("''", "'")
}

#[cfg(test)]
#[path = "scan_tests.rs"]
mod tests;
