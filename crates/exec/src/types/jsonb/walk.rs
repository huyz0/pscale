//! A document from its first byte to its last, without recursion.

use super::{Item, JsonbRef, Shape};

/// What a [`Walk`] comes by.
#[derive(Clone, Copy, Debug)]
pub enum Token<'a> {
    /// The start of a container, which has so many elements or pairs.
    Begin(Shape, usize),
    /// A key; its value is next.
    Key(&'a [u8]),
    /// A scalar.
    Scalar(Item<'a>),
    /// A container's end.
    End(Shape),
}

/// A place in a container: before an element, a key, or the value of one.
#[derive(Clone, Copy)]
pub(crate) struct Place<'a> {
    of: JsonbRef<'a>,
    next: usize,
    /// Where the next key and the next value start.
    key: usize,
    value: usize,
}

impl<'a> Place<'a> {
    #[inline]
    pub(crate) fn new(of: JsonbRef<'a>) -> Place<'a> {
        let value = match of.shape {
            Shape::Object => of.start(of.len),
            _ => 0,
        };
        Place {
            of,
            next: 0,
            key: 0,
            value,
        }
    }

    #[inline]
    pub(crate) fn shape(&self) -> Shape {
        self.of.shape
    }

    /// Whether nothing, or all, of the container is behind this place.
    #[inline]
    pub(crate) fn is_first(&self) -> bool {
        self.next == 0
    }

    #[inline]
    pub(crate) fn is_last(&self) -> bool {
        self.next == self.of.len
    }

    /// The next key of an object; its value is next.
    #[inline]
    pub(crate) fn key(&mut self) -> &'a [u8] {
        let item = self.of.item_from(self.next, self.key);
        self.key += item.bytes.len();
        item.bytes
    }

    /// The next element, or the value of the key that came last.
    #[inline]
    pub(crate) fn value(&mut self) -> Item<'a> {
        let entry = match self.of.shape {
            Shape::Object => self.of.len + self.next,
            _ => self.next,
        };
        let item = self.of.item_from(entry, self.value);
        self.value += item.bytes.len();
        self.next += 1;
        item
    }
}

/// How many containers around another are kept without an allocation.
const NEAR: usize = 4;

/// The places in the containers around another.
#[derive(Default)]
pub(crate) struct Around<'a> {
    /// The first of them, and those further in.
    near: [Option<Place<'a>>; NEAR],
    far: Vec<Place<'a>>,
    len: usize,
}

impl<'a> Around<'a> {
    #[inline]
    pub(crate) fn push(&mut self, place: Place<'a>) {
        match self.near.get_mut(self.len) {
            Some(near) => *near = Some(place),
            None => self.far.push(place),
        }
        self.len += 1;
    }

    #[inline]
    pub(crate) fn pop(&mut self) -> Option<Place<'a>> {
        self.len = self.len.checked_sub(1)?;
        match self.near.get(self.len) {
            Some(near) => *near,
            None => self.far.pop(),
        }
    }

    /// How many there are.
    pub(crate) fn len(&self) -> usize {
        self.len
    }
}

/// The tokens of a document (`JsonbIterator`). It allocates only where
/// containers nest deeper than most ever do.
pub struct Walk<'a> {
    now: Option<Place<'a>>,
    /// Whether the value of a key is next.
    keyed: bool,
    around: Around<'a>,
    /// A container to go into.
    enter: Option<JsonbRef<'a>>,
}

impl<'a> Walk<'a> {
    /// Over all of a document.
    pub fn new(of: JsonbRef<'a>) -> Walk<'a> {
        Walk {
            now: None,
            keyed: false,
            around: Around::default(),
            enter: Some(of),
        }
    }
}

impl<'a> Iterator for Walk<'a> {
    type Item = Token<'a>;

    #[inline]
    fn next(&mut self) -> Option<Token<'a>> {
        let of = match self.enter.take() {
            Some(of) => of,
            None => {
                let place = self.now.as_mut()?;
                if place.is_last() {
                    let shape = place.shape();
                    self.now = self.around.pop();
                    return Some(Token::End(shape));
                }
                if place.shape() == Shape::Object && !self.keyed {
                    self.keyed = true;
                    return Some(Token::Key(place.key()));
                }
                self.keyed = false;
                let item = place.value();
                match item.container() {
                    Some(of) => of,
                    None => return Some(Token::Scalar(item)),
                }
            }
        };
        if let Some(outer) = self.now.replace(Place::new(of)) {
            self.around.push(outer);
        }
        Some(Token::Begin(of.shape, of.len))
    }
}
