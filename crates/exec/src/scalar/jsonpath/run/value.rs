//! What a path gives: values of the documents it reads, or made on the way,
//! and the memory they are kept in.

use std::cell::OnceCell;

use crate::error::Result;
use crate::eval::room::Room;
use crate::func::kernel::Out;
use crate::memory::MemoryBudget;
use crate::scalar::fmt::DateTemplate;
use crate::scalar::fmt::date_std::Moment;
use crate::types::Numeric;
use crate::types::jsonb::number::pack;
use crate::types::jsonb::{Builder, Item, JsonbRef, Number, Shape, Tag};

/// A value a path has come to.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Value<'r> {
    /// An [`Item`] of a document, of the path itself, or of what was [`Made`].
    Of(Tag, &'r [u8]),
    /// A number that was computed: its mantissa in two halves, the low one
    /// first, and its scale. Both are laid out to take 24 bytes.
    Num([u64; 2], u16),
    /// A date or time, which documents have as strings.
    Time(Moment),
}

const _: () = assert!(size_of::<Value<'static>>() == 24);

impl<'r> Value<'r> {
    #[inline]
    pub(super) fn of(i: Item<'r>) -> Value<'r> {
        Value::Of(i.tag, i.bytes)
    }

    /// The item it is, unless it was computed.
    #[inline]
    pub(crate) fn item(self) -> Option<Item<'r>> {
        match self {
            Value::Of(tag, bytes) => Some(Item { tag, bytes }),
            _ => None,
        }
    }

    #[inline]
    pub(super) fn num(n: Numeric) -> Value<'r> {
        let halves = [n.mantissa as u64, (n.mantissa >> 64) as u64];
        Value::Num(halves, n.scale)
    }

    pub(super) fn whole(v: i64) -> Value<'r> {
        Value::num(Numeric::from_i64(v))
    }

    pub(super) fn string(s: &'r [u8]) -> Value<'r> {
        Value::of(Item::string(s))
    }

    /// Its tag, if it is a value that documents have.
    #[inline]
    pub(super) fn tag(self) -> Option<Tag> {
        match self {
            Value::Of(tag, _) => Some(tag),
            Value::Num(..) => Some(Tag::Decimal),
            Value::Time(_) => None,
        }
    }

    #[inline]
    pub(super) fn number(self) -> Option<Number<'r>> {
        match self {
            Value::Of(tag, bytes) => Item { tag, bytes }.number(),
            Value::Num(m, scale) => Some(Number::Small(numeric(m, scale))),
            Value::Time(_) => None,
        }
    }

    /// The string it is.
    #[inline]
    pub(super) fn text(self) -> Option<&'r [u8]> {
        match self {
            Value::Of(Tag::String, text) => Some(text),
            _ => None,
        }
    }

    /// The container of this shape that it is.
    #[inline]
    pub(super) fn container(self, shape: Shape) -> Option<JsonbRef<'r>> {
        self.item()?.container().filter(|c| c.shape() == shape)
    }

    /// `jsonb_typeof` it (`JsonbTypeName`).
    pub(super) fn type_name(self) -> &'static str {
        let tag = match (self.tag(), self) {
            (Some(tag), _) => tag,
            (None, Value::Time(m)) => return m.kind.name(),
            (None, _) => unreachable!("a value that is nothing"),
        };
        match tag {
            Tag::Null => "null",
            Tag::String => "string",
            Tag::False | Tag::True => "boolean",
            Tag::Container if self.container(Shape::Object).is_some() => "object",
            Tag::Container => "array",
            _ => "number",
        }
    }

    /// Appends the document that is this value alone.
    pub(crate) fn write(self, out: &mut Out<'_>) -> Result<()> {
        match self {
            Value::Of(tag, bytes) => Item { tag, bytes }.write(out.spare(bytes.len() + 8)?),
            Value::Num(m, scale) => {
                let out = out.spare(26)?;
                let from = out.len();
                let tag = pack(numeric(m, scale), out);
                tag.close(out.len() - from, out);
            }
            Value::Time(m) => {
                let out = out.spare(Moment::WIDEST + 8)?;
                let from = out.len();
                m.print(out);
                Tag::String.close(out.len() - from, out);
            }
        }
        Ok(())
    }

    /// Makes it the next value of a document.
    pub(crate) fn push(self, to: &mut Builder<'r, '_>) -> Result<()> {
        match self {
            Value::Of(tag, bytes) => to.item(Item { tag, bytes }),
            Value::Num(m, scale) => to.write(18, |own| Ok(pack(numeric(m, scale), own))),
            Value::Time(m) => to.write(Moment::WIDEST, |own| {
                m.print(own);
                Ok(Tag::String)
            }),
        }
    }
}

#[inline]
fn numeric([low, high]: [u64; 2], scale: u16) -> Numeric {
    Numeric {
        mantissa: i128::from(high as i64) << 64 | i128::from(low),
        scale,
    }
}

/// The values a part of a path gives, mostly one.
#[derive(Debug, Default)]
pub(crate) struct Seq<'r> {
    one: Option<Value<'r>>,
    /// All of them, if there are more.
    more: Vec<Value<'r>>,
}

impl<'r> Seq<'r> {
    #[inline]
    pub(crate) fn values(&self) -> &[Value<'r>] {
        match &self.one {
            Some(one) => std::slice::from_ref(one),
            None => &self.more,
        }
    }

    /// The value it is, if it is one.
    #[inline]
    pub(super) fn single(&self) -> Option<Value<'r>> {
        match self.values() {
            [v] => Some(*v),
            _ => None,
        }
    }
}

/// Strings and documents made for one call, each of which stays where it is
/// until all go.
#[derive(Default)]
pub(crate) struct Made(OnceCell<Box<Link>>);

struct Link {
    bytes: Box<[u8]>,
    next: Made,
}

impl Made {
    /// Keeps `bytes`, of which this has none yet; the next go to what is
    /// given with them.
    pub(super) fn keep(&self, bytes: &[u8]) -> (&[u8], &Made) {
        let link = self.0.get_or_init(|| {
            Box::new(Link {
                bytes: bytes.into(),
                next: Made::default(),
            })
        });
        (&link.bytes, &link.next)
    }
}

impl Drop for Made {
    fn drop(&mut self) {
        // One after another: they may be many.
        let mut next = self.0.take();
        while let Some(mut link) = next {
            next = link.next.0.take();
        }
    }
}

/// What calls leave to the next: buffers, and the count of their memory.
pub(crate) struct Kept<'e> {
    spare: Vec<Vec<Value<'static>>>,
    /// The bytes that this call takes.
    bytes: usize,
    room: Room<'e>,
    /// Where documents are written before they are kept.
    pub(super) work: Out<'e>,
    /// The templates of times read last, and their texts.
    templates: Vec<(Vec<u8>, DateTemplate)>,
    /// The steps taken since it was asked last whether to go on.
    pub(super) steps: u32,
}

/// The buffer of `v`, for others: collected in place, it is the same one.
fn emptied<'b>(mut v: Vec<Value<'_>>) -> Vec<Value<'b>> {
    v.clear();
    v.into_iter().map(|_| Value::of(Item::NULL)).collect()
}

const SIZE: usize = size_of::<Value<'static>>();

/// Bytes that a template takes for each of its text, with that.
const TEMPLATE: usize = DateTemplate::SIZE + 1;

/// How many templates are kept.
const TEMPLATES: usize = 4;

impl<'e> Kept<'e> {
    pub(crate) fn new(budget: Option<&'e MemoryBudget>) -> Kept<'e> {
        Kept {
            spare: Vec::new(),
            bytes: 0,
            room: Room::new(budget),
            work: Out::new(budget),
            templates: Vec::new(),
            steps: 0,
        }
    }

    /// Begins a call: what others made is gone.
    pub(super) fn begin(&mut self) {
        let spare = self.spare.iter().map(|v| v.capacity() * SIZE);
        let templates = (self.templates.iter()).map(|(text, _)| text.len() * TEMPLATE);
        self.bytes = spare.chain(templates).sum();
    }

    /// The template that `text` is; a path has few of them.
    pub(super) fn template(&mut self, text: &[u8]) -> Result<&DateTemplate> {
        let found = self.templates.iter().position(|(t, _)| t == text);
        let i = match found {
            Some(i) => i,
            None => {
                self.count(text.len() * TEMPLATE)?;
                let read = DateTemplate::standard(&String::from_utf8_lossy(text))?;
                if self.templates.len() == TEMPLATES {
                    self.templates.clear();
                }
                self.templates.push((text.into(), read));
                self.templates.len() - 1
            }
        };
        Ok(&self.templates[i].1)
    }

    /// Counts `bytes` more until the call is over.
    pub(super) fn count(&mut self, bytes: usize) -> Result<()> {
        self.bytes += bytes;
        self.room.fit(self.bytes)
    }

    #[inline]
    pub(super) fn push<'r>(&mut self, to: &mut Seq<'r>, v: Value<'r>) -> Result<()> {
        if to.more.is_empty() {
            let Some(first) = to.one.take() else {
                to.one = Some(v);
                return Ok(());
            };
            if to.more.capacity() == 0 {
                to.more = emptied(self.spare.pop().unwrap_or_default());
            }
            self.append(&mut to.more, first)?;
        }
        self.append(&mut to.more, v)
    }

    #[inline]
    fn append<'r>(&mut self, to: &mut Vec<Value<'r>>, v: Value<'r>) -> Result<()> {
        if to.len() == to.capacity() {
            let more = to.len().max(8);
            self.count(more * SIZE)?;
            to.reserve_exact(more);
        }
        to.push(v);
        Ok(())
    }

    /// Takes back the buffer of a sequence that is read.
    #[inline]
    pub(crate) fn give(&mut self, seq: Seq<'_>) {
        if seq.more.capacity() > 0 {
            self.spare.push(emptied(seq.more));
        }
    }
}
