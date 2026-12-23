//! Values in documents, found by key, by place and by path (`get_worker`
//! and `jsonb_get_element`).

use super::lex::{Lexer, Token, plain};
use super::parse::check_escapes;
use super::print::{print, print_scalar};
use crate::error::{ExecError, Result, SqlState};
use crate::func::kernel::Out;
use crate::types::array::ArrayRef;
use crate::types::jsonb::{Around, Item, JsonbRef, Shape, Tag};

/// The way to a value: at each level a key in an object, or a place in an
/// array.
pub(crate) trait Path {
    fn levels(&self) -> usize;
    /// The key at a level.
    fn key(&self, level: usize) -> Option<&[u8]>;
    /// The place at a level, from the end if negative.
    fn place(&self, level: usize) -> Option<i32>;
}

/// A path of one level.
pub(crate) enum Step<'a> {
    /// To the value of a key.
    Key(&'a [u8]),
    /// To an element.
    Element(i32),
}

impl Path for Step<'_> {
    #[inline]
    fn levels(&self) -> usize {
        1
    }

    #[inline]
    fn key(&self, _: usize) -> Option<&[u8]> {
        match self {
            Step::Key(key) => Some(key),
            Step::Element(_) => None,
        }
    }

    #[inline]
    fn place(&self, _: usize) -> Option<i32> {
        match self {
            Step::Key(_) => None,
            Step::Element(i) => (*i != i32::MIN).then_some(*i),
        }
    }
}

/// A path of texts, none of them null.
impl Path for ArrayRef<'_> {
    fn levels(&self) -> usize {
        self.len()
    }

    fn key(&self, level: usize) -> Option<&[u8]> {
        self.item(level)
    }

    fn place(&self, level: usize) -> Option<i32> {
        place(self.item(level)?)
    }
}

/// The place a text names; the least `integer` stands for none.
fn place(text: &[u8]) -> Option<i32> {
    integer(text).filter(|i| *i != i32::MIN)
}

/// `strtoint` of a whole text.
pub(crate) fn integer(text: &[u8]) -> Option<i32> {
    if let [c @ b'0'..=b'9'] = text {
        return Some(i32::from(c - b'0'));
    }
    let blank = |c: &u8| matches!(c, b' ' | b'\t'..=b'\r');
    let from = text.iter().position(|c| !blank(c))?;
    // As `strtol` does, this takes a sign of either kind.
    let digits = std::str::from_utf8(&text[from..]).ok()?;
    digits.parse().ok()
}

/// A `json` text, which is known to be one, and a place in it.
#[derive(Clone, Copy)]
pub(crate) struct Scan<'a> {
    pub text: &'a [u8],
    pub at: usize,
}

/// An array or an object that the path may lead into.
#[derive(Clone, Copy)]
struct Level {
    object: bool,
    /// Whether the path has led here.
    ok: bool,
    /// The element that comes next, and the one looked for.
    next: usize,
    want: Option<usize>,
}

impl<'a> Scan<'a> {
    #[inline]
    pub(crate) fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    #[inline]
    pub(crate) fn blanks(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.peek() {
            self.at += 1;
        }
    }

    /// Goes past the string that begins here; whether it has escapes.
    #[inline]
    fn string(&mut self) -> bool {
        let mut escapes = false;
        self.at += 1;
        loop {
            self.at += plain(self.text.get(self.at..).unwrap_or_default());
            match self.peek() {
                Some(b'\\') => {
                    escapes = true;
                    self.at += 2;
                }
                _ => {
                    self.at += 1;
                    return escapes;
                }
            }
        }
    }

    /// Goes past the value that begins here, and gives its text.
    #[inline]
    pub(crate) fn value(&mut self) -> &'a [u8] {
        let from = self.at;
        match self.peek() {
            Some(b'"') => {
                self.string();
            }
            Some(b'{' | b'[') => self.container(),
            _ => {
                self.at += 1;
                while let Some(b'0'..=b'9' | b'a'..=b'z' | b'.' | b'E' | b'+' | b'-') = self.peek()
                {
                    self.at += 1;
                }
            }
        }
        self.text.get(from..self.at).unwrap_or_default()
    }

    fn container(&mut self) {
        let mut depth = 0;
        while let Some(c) = self.peek() {
            match c {
                b'"' => {
                    self.string();
                    continue;
                }
                b'{' | b'[' => depth += 1,
                b'}' | b']' => depth -= 1,
                _ => {}
            }
            self.at += 1;
            if depth == 0 {
                return;
            }
        }
    }

    /// Goes to the container's next member; false at its end.
    #[inline]
    pub(crate) fn member(&mut self) -> bool {
        self.blanks();
        if self.peek() == Some(b',') {
            self.at += 1;
            self.blanks();
        }
        !matches!(self.peek(), None | Some(b']' | b'}'))
    }

    /// Goes past the array's next element, and gives its text.
    #[inline]
    pub(crate) fn element(&mut self) -> Option<&'a [u8]> {
        self.member().then(|| self.value())
    }

    /// Goes past the key that begins here, and gives it in its quotes with whether it has
    /// escapes. The value is next.
    #[inline]
    pub(crate) fn key(&mut self) -> (&'a [u8], bool) {
        let from = self.at;
        let escapes = self.string();
        let quoted = self.text.get(from..self.at).unwrap_or_default();
        self.blanks();
        self.at += 1;
        self.blanks();
        (quoted, escapes)
    }

    /// How many elements the array has that begins here.
    fn count(&self) -> usize {
        let mut ahead = Scan {
            text: self.text,
            at: self.at + 1,
        };
        let mut n = 0;
        loop {
            ahead.blanks();
            match ahead.peek() {
                None | Some(b']') => return n,
                Some(b',') => ahead.at += 1,
                _ => {
                    ahead.value();
                    n += 1;
                }
            }
        }
    }

    /// Whether the key of these bytes, in quotes, is `key`.
    #[inline]
    fn is_key(quoted: &[u8], escapes: bool, key: &[u8]) -> bool {
        if escapes {
            return with_string(quoted, |s| s == key);
        }
        quoted.len() == key.len() + 2 && quoted[1..=key.len()] == *key
    }

    /// Goes into the container that begins here.
    #[inline]
    fn enter(
        &mut self,
        path: &impl Path,
        level: usize,
        ok: bool,
        turned: &mut Vec<(usize, usize)>,
    ) -> Level {
        let object = self.peek() == Some(b'{');
        let mut want = None;
        if !object && let Some(place) = path.place(level) {
            want = usize::try_from(place).ok();
            if want.is_none() {
                // Postgres turns a place counted from the end of an array to
                // one from the start for every array after it on that level.
                let before = turned.iter().find(|(l, _)| *l == level);
                want = before.map(|(_, at)| *at);
                if want.is_none() {
                    want = self.count().checked_sub(place.unsigned_abs() as usize);
                    if let Some(at) = want.filter(|_| level > 0) {
                        turned.push((level, at));
                    }
                }
            }
        }
        self.at += 1;
        Level {
            object,
            ok,
            next: 0,
            want,
        }
    }
}

/// Calls `f` with the string that a text in quotes is; damaged, an empty one.
pub(crate) fn with_string<T>(quoted: &[u8], f: impl FnOnce(&[u8]) -> T) -> T {
    let mut lexer = Lexer::new(quoted, true);
    if lexer.next().is_err() || lexer.token != Token::String {
        return f(b"");
    }
    match lexer.string() {
        Ok(s) | Err(s) => f(s),
    }
}

/// The text of the value a path of one level or more leads to. Of keys that
/// are there twice the last counts, on the last level alone.
fn find<'a>(text: &'a [u8], path: &impl Path) -> Option<&'a [u8]> {
    let mut s = Scan { text, at: 0 };
    s.blanks();
    let last = path.levels() - 1;
    let mut turned = Vec::new();
    // Then arrays that the path does not lead into matter too.
    let every = (1..=last).any(|l| path.place(l).is_some_and(|i| i < 0));
    let mut around = Around::default();
    let mut found = None;
    if !matches!(s.peek(), Some(b'{' | b'[')) {
        return None;
    }
    let mut now = s.enter(path, 0, true, &mut turned);
    loop {
        s.blanks();
        match s.peek() {
            None => return found,
            Some(b'}' | b']') => {
                s.at += 1;
                match around.pop() {
                    Some(outer) => now = outer,
                    None => return found,
                }
                continue;
            }
            Some(b',') => {
                s.at += 1;
                s.blanks();
            }
            _ => {}
        }
        let level = around.len();
        let hit = if now.object {
            let (quoted, escapes) = s.key();
            let key = path.key(level).filter(|_| now.ok);
            key.is_some_and(|k| Scan::is_key(quoted, escapes, k))
        } else {
            now.next += 1;
            now.ok && now.want == Some(now.next - 1)
        };
        if level < last {
            if (hit || every) && matches!(s.peek(), Some(b'{' | b'[')) {
                around.push(now);
                now = s.enter(path, level + 1, hit, &mut turned);
            } else {
                s.value();
            }
            continue;
        }
        let value = s.value();
        if hit {
            found = Some(value);
            // No other element of an array is this one.
            if last == 0 && !now.object {
                return found;
            }
        }
    }
}

/// Postgres resolves every escape in a text it looks into, and some cannot be.
pub(crate) fn resolvable(text: &[u8]) -> Result<()> {
    match memchr::memchr(b'\\', text) {
        Some(at) if memchr::memmem::find(&text[at..], b"\\u").is_some() => check_escapes(text),
        _ => Ok(()),
    }
}

/// What a path leads to in a `json`: all of it if the path is empty.
pub(crate) fn look<'a>(text: &'a [u8], path: &impl Path) -> Result<Option<&'a [u8]>> {
    resolvable(text)?;
    if path.levels() > 0 {
        return Ok(find(text, path));
    }
    let mut s = Scan { text, at: 0 };
    s.blanks();
    Ok(Some(s.value()))
}

/// `json -> x` and `json #> path`.
pub(crate) fn json(text: &[u8], path: &impl Path, out: &mut Out<'_>) -> Result<bool> {
    match look(text, path)? {
        None => Ok(false),
        Some(v) => out.put(from_start(text, path, v)).map(|()| true),
    }
}

/// `json ->> x` and `json #>> path`: a string without its quotes and its
/// escapes, and null for `null`.
pub(crate) fn json_text(text: &[u8], path: &impl Path, out: &mut Out<'_>) -> Result<bool> {
    match look(text, path)? {
        None => Ok(false),
        Some(v @ (b"null" | [b'"', ..])) => value_text(v, out),
        Some(v) => out.put(from_start(text, path, v)).map(|()| true),
    }
}

/// Gives the value whose text `v` is as `->>` does.
#[inline]
pub(crate) fn value_text(v: &[u8], out: &mut Out<'_>) -> Result<bool> {
    match v {
        b"null" => return Ok(false),
        [b'"', inner @ .., b'"'] => match memchr::memchr(b'\\', inner) {
            None => out.put(inner)?,
            Some(_) => with_string(v, |s| out.put(s))?,
        },
        _ => out.put(v)?,
    }
    Ok(true)
}

/// A scalar that is all of a `json` keeps the blanks before it, as in
/// Postgres.
fn from_start<'a>(text: &'a [u8], path: &impl Path, v: &'a [u8]) -> &'a [u8] {
    match v {
        [b'{' | b'[', ..] => v,
        _ if path.levels() == 0 => text.trim_ascii_end(),
        _ => v,
    }
}

/// `json_array_length`.
pub(crate) fn json_length(text: &[u8]) -> Result<i32> {
    let mut s = Scan { text, at: 0 };
    s.blanks();
    match s.peek() {
        Some(b'[') => Ok(s.count() as i32),
        Some(b'{') => Err(no_length("a non-array")),
        _ => Err(no_length("a scalar")),
    }
}

/// `jsonb_array_length`.
pub(crate) fn length(of: JsonbRef<'_>) -> Result<i32> {
    match of.shape() {
        Shape::Array => Ok(of.len() as i32),
        Shape::Object => Err(no_length("a non-array")),
        Shape::Scalar => Err(no_length("a scalar")),
    }
}

#[cold]
fn no_length(of: &str) -> ExecError {
    ExecError::new(
        SqlState::InvalidParameterValue,
        format!("cannot get array length of {of}"),
    )
}

/// `json_typeof`.
pub(crate) fn json_type(text: &[u8]) -> &'static [u8] {
    match text.trim_ascii_start().first() {
        Some(b'{') => b"object",
        Some(b'[') => b"array",
        Some(b'"') => b"string",
        Some(b't' | b'f') => b"boolean",
        Some(b'n') => b"null",
        _ => b"number",
    }
}

/// Gives a value in a `jsonb` as a document, if there is one.
#[inline]
pub(crate) fn give(v: Option<Item<'_>>, out: &mut Out<'_>) -> Result<bool> {
    let Some(v) = v else { return Ok(false) };
    v.write(out.spare(v.bytes.len() + 8)?);
    Ok(true)
}

/// Gives it as `->>` does: a string as it is, and null for `null`.
#[inline]
pub(crate) fn give_text(v: Option<Item<'_>>, out: &mut Out<'_>) -> Result<bool> {
    match v {
        None => return Ok(false),
        Some(v) => match v.tag {
            Tag::Null => return Ok(false),
            Tag::String => out.put(v.bytes)?,
            Tag::Container => print(JsonbRef::of(v.bytes), false, out)?,
            _ => print_scalar(v, out)?,
        },
    }
    Ok(true)
}

/// What a path of one level or more leads to in a `jsonb`.
pub(crate) fn at<'a>(of: JsonbRef<'a>, path: &impl Path) -> Option<Item<'a>> {
    let mut now = Some(of).filter(|of| of.shape() != Shape::Scalar);
    let mut found = None;
    for level in 0..path.levels() {
        let of = now?;
        let item = match of.shape() {
            Shape::Object => of.get(path.key(level)?)?,
            _ => of.element(path.place(level)?)?,
        };
        now = item.container();
        found = Some(item);
    }
    found
}
