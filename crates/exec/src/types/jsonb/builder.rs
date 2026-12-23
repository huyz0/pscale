//! How documents are made: what is in one is noted in the order it comes,
//! and written once all of it is known, each byte of it once.

use super::{Item, KIND_SHIFT, MAX_BYTES, Shape, Tag, key_order, number, trailer};
use crate::error::{ExecError, Result, SqlState};
use crate::eval::room::Room;
use crate::func::kernel::{Out, one};
use crate::memory::MemoryBudget;
use crate::types::{Datum, Numeric, TypeKind};

/// A value noted.
#[derive(Clone, Copy)]
enum Node<'a> {
    /// A key, a scalar, or a container that is there already.
    Item(Item<'a>),
    /// The same, its bytes in the builder's own.
    Own { tag: Tag, from: u32, to: u32 },
    /// A container whose values follow, up to node `end`.
    Open { shape: Shape, end: u32 },
}

/// A container being written.
struct Frame {
    shape: Shape,
    /// Its values not written yet are `order[next..]`.
    next: usize,
    /// Where its part of `order` and of `ends` starts.
    order: usize,
    ends: usize,
    /// Where it starts in the output.
    start: usize,
}

/// Makes documents, one after another, with the same buffers.
pub struct Builder<'a, 'b> {
    nodes: Vec<Node<'a>>,
    /// The containers not ended yet.
    open: Vec<u32>,
    own: Vec<u8>,
    frames: Vec<Frame>,
    order: Vec<u32>,
    pairs: Vec<(u32, u32)>,
    ends: Vec<u32>,
    room: Room<'b>,
    /// How much of `own` is counted.
    counted: usize,
    /// For the object that a document is.
    rules: Rules,
}

/// What an object does not have.
#[derive(Clone, Copy, Default)]
pub(crate) struct Rules {
    /// Keys more than once: that is an error.
    pub(crate) unique: bool,
    /// Values that are null: such a pair is left out.
    pub(crate) no_nulls: bool,
}

/// The buffers of a builder that is no more, for the next.
#[derive(Default)]
pub(crate) struct Buffers {
    nodes: Vec<Node<'static>>,
    open: Vec<u32>,
    own: Vec<u8>,
    frames: Vec<Frame>,
    order: Vec<u32>,
    pairs: Vec<(u32, u32)>,
    ends: Vec<u32>,
}

/// The most nodes and bytes whose buffers are kept.
const KEPT: usize = 4 << 10;

/// The same buffer for notes on other values.
fn emptied<'x>(mut nodes: Vec<Node<'_>>) -> Vec<Node<'x>> {
    nodes.clear();
    // Collected in place, with nothing to collect.
    let none = nodes.into_iter().map(|_| Node::Item(Item::NULL));
    none.collect()
}

impl<'a, 'b> Builder<'a, 'b> {
    /// One with buffers that were another's.
    pub(crate) fn with(b: Buffers, budget: Option<&'b MemoryBudget>) -> Builder<'a, 'b> {
        Builder {
            nodes: emptied(b.nodes),
            open: b.open,
            own: b.own,
            frames: b.frames,
            order: b.order,
            pairs: b.pairs,
            ends: b.ends,
            ..Builder::new(budget)
        }
    }

    /// Its buffers, if they are small.
    pub(crate) fn buffers(mut self) -> Buffers {
        self.clear();
        if self.nodes.capacity().max(self.own.capacity()) > KEPT {
            return Buffers::default();
        }
        Buffers {
            nodes: emptied(self.nodes),
            open: self.open,
            own: self.own,
            frames: self.frames,
            order: self.order,
            pairs: self.pairs,
            ends: self.ends,
        }
    }

    /// Has the object that the document is follow `rules`.
    pub(crate) fn rules(&mut self, rules: Rules) {
        self.rules = rules;
    }

    /// One whose notes count against `budget`.
    pub fn new(budget: Option<&'b MemoryBudget>) -> Builder<'a, 'b> {
        Builder {
            nodes: Vec::new(),
            open: Vec::new(),
            own: Vec::new(),
            frames: Vec::new(),
            order: Vec::new(),
            pairs: Vec::new(),
            ends: Vec::new(),
            room: Room::new(budget),
            counted: 0,
            rules: Rules::default(),
        }
    }

    /// Forgets the document begun.
    pub(crate) fn clear(&mut self) {
        self.nodes.clear();
        self.open.clear();
        self.own.clear();
        self.frames.clear();
        self.order.clear();
        self.ends.clear();
    }

    #[inline]
    fn push(&mut self, node: Node<'a>) -> Result<()> {
        if self.nodes.len() == self.nodes.capacity() {
            self.grow()?;
        }
        self.nodes.push(node);
        Ok(())
    }

    /// Room for twice as many notes. Writing takes at most half as much
    /// again for each.
    #[cold]
    fn grow(&mut self) -> Result<()> {
        let more = self.nodes.len().max(16);
        self.fit(self.nodes.len() + more)?;
        self.nodes.reserve_exact(more);
        Ok(())
    }

    fn fit(&mut self, nodes: usize) -> Result<()> {
        self.count(nodes, self.own.capacity())
    }

    /// Counts room for so many nodes and for `own` bytes of its own.
    fn count(&mut self, nodes: usize, own: usize) -> Result<()> {
        let each = 3 * std::mem::size_of::<Node<'_>>() / 2;
        self.room.fit(nodes * each + own)?;
        self.counted = own;
        Ok(())
    }

    /// Room for `n` more bytes of its own, counted before it is taken.
    #[cold]
    fn grow_own(&mut self, n: usize) -> Result<()> {
        let len = self.own.len();
        let room = (len + n).max(64).next_power_of_two();
        self.count(self.nodes.capacity(), room)?;
        self.own.reserve_exact(room - len);
        Ok(())
    }

    /// Begins an array or an object.
    #[inline]
    pub fn begin(&mut self, shape: Shape) -> Result<()> {
        self.open.push(self.nodes.len() as u32);
        self.push(Node::Open { shape, end: 0 })
    }

    /// Ends the container begun last.
    #[inline]
    pub fn end(&mut self) {
        let now = self.nodes.len() as u32;
        if let Some(at) = self.open.pop()
            && let Node::Open { end, .. } = &mut self.nodes[at as usize]
        {
            *end = now;
        }
    }

    /// The next element, key or value of a key.
    #[inline]
    pub(crate) fn item(&mut self, item: Item<'a>) -> Result<()> {
        if item.bytes.len() > MAX_BYTES {
            return Err(too_long(item.tag));
        }
        self.push(Node::Item(item))
    }

    /// The same, of bytes that do not last.
    pub fn copy(&mut self, item: Item<'_>) -> Result<()> {
        self.write(item.bytes.len(), |own| {
            own.extend_from_slice(item.bytes);
            Ok(item.tag)
        })
    }

    /// The same, of the bytes `f` writes, which are about `n`.
    #[inline]
    pub(crate) fn write(
        &mut self,
        n: usize,
        f: impl FnOnce(&mut Vec<u8>) -> Result<Tag>,
    ) -> Result<()> {
        let from = self.own.len();
        let tag = f(self.spare(n)?)?;
        self.wrote(tag, from)
    }

    /// The same, a string of the parts `f` puts.
    pub(crate) fn parts(
        &mut self,
        f: impl FnOnce(&mut dyn FnMut(&str) -> Result<()>) -> Result<()>,
    ) -> Result<()> {
        let from = self.own.len();
        f(&mut |part| {
            self.spare(part.len())?.extend_from_slice(part.as_bytes());
            Ok(())
        })?;
        self.wrote(Tag::String, from)
    }

    /// Its own bytes, with room for `n` more.
    #[inline]
    fn spare(&mut self, n: usize) -> Result<&mut Vec<u8>> {
        if self.own.capacity() - self.own.len() < n {
            self.grow_own(n)?;
        }
        Ok(&mut self.own)
    }

    /// Notes the value that its own bytes have from `from` on.
    #[inline]
    fn wrote(&mut self, tag: Tag, from: usize) -> Result<()> {
        let to = self.own.len();
        if self.own.capacity() > self.counted {
            self.fit(self.nodes.capacity())?;
        }
        if to - from > MAX_BYTES {
            return Err(too_long(tag));
        }
        let end = u32::try_from(to).map_err(|_| too_large(Shape::Array))?;
        self.push(Node::Own {
            tag,
            from: from as u32,
            to: end,
        })
    }

    fn own(&self, node: u32) -> Item<'_> {
        match self.nodes[node as usize] {
            Node::Item(i) => i,
            Node::Own { tag, from, to } => Item {
                tag,
                bytes: &self.own[from as usize..to as usize],
            },
            Node::Open { .. } => Item::NULL,
        }
    }

    /// The node after `node` and all that is in it.
    #[inline]
    fn after(&self, node: u32) -> u32 {
        match self.nodes[node as usize] {
            Node::Open { end, .. } => end,
            _ => node + 1,
        }
    }

    /// Appends the document, and forgets it.
    pub(crate) fn finish(&mut self, out: &mut Out<'_>) -> Result<()> {
        let out = out.spare(self.size())?;
        match self.nodes.first() {
            Some(Node::Open { .. }) => {
                self.enter(0, out.len())?;
                self.write_out(out)?;
            }
            Some(_) => self.own(0).write(out),
            None => {}
        }
        self.clear();
        Ok(())
    }

    /// The document, which is forgotten.
    pub fn build(&mut self) -> Result<Datum> {
        one(TypeKind::Jsonb, None, |out| self.finish(out))
    }

    /// The most bytes `finish` appends.
    fn size(&self) -> usize {
        let item = |n: &Node<'_>| match n {
            Node::Item(i) => i.bytes.len(),
            _ => 0,
        };
        self.own.len() + 8 * self.nodes.len() + self.nodes.iter().map(item).sum::<usize>()
    }

    /// Lists what container `node` has, in the order it is written.
    fn enter(&mut self, node: u32, start: usize) -> Result<()> {
        let Node::Open { shape, end } = self.nodes[node as usize] else {
            return Ok(());
        };
        let order = self.order.len();
        let mut at = node + 1;
        if shape == Shape::Object {
            let rules = if node == 0 {
                self.rules
            } else {
                Rules::default()
            };
            self.list_pairs(at, end, rules)?;
        } else {
            while at < end {
                self.order.push(at);
                at = self.after(at);
            }
        }
        self.frames.push(Frame {
            shape,
            next: order,
            order,
            ends: self.ends.len(),
            start,
        });
        Ok(())
    }

    /// An object's keys in order, then their values; of equal keys the last.
    fn list_pairs(&mut self, mut at: u32, end: u32, rules: Rules) -> Result<()> {
        let mut pairs = std::mem::take(&mut self.pairs);
        pairs.clear();
        let mut sorted = true;
        while at < end {
            if let Some(&(last, _)) = pairs.last() {
                sorted &= key_order(self.own(last).bytes, self.own(at).bytes).is_lt();
            }
            pairs.push((at, at + 1));
            at = self.after(at + 1);
        }
        if !sorted {
            pairs.sort_unstable_by(|a, b| {
                let keys = key_order(self.own(a.0).bytes, self.own(b.0).bytes);
                keys.then(b.0.cmp(&a.0))
            });
        }
        let same = |a: &(u32, u32), b: &(u32, u32)| self.own(a.0).bytes == self.own(b.0).bytes;
        if rules.unique && pairs.windows(2).any(|p| same(&p[0], &p[1])) {
            let message = "duplicate JSON object key value";
            return Err(ExecError::new(SqlState::DuplicateJsonKey, message));
        }
        if rules.no_nulls {
            pairs.retain(|p| !self.is_null(p.1));
        }
        if !sorted {
            pairs.dedup_by(|b, a| same(a, b));
        }
        self.order.extend(pairs.iter().map(|p| p.0));
        self.order.extend(pairs.iter().map(|p| p.1));
        self.pairs = pairs;
        Ok(())
    }

    fn is_null(&self, node: u32) -> bool {
        !matches!(self.nodes[node as usize], Node::Open { .. }) && self.own(node).tag == Tag::Null
    }

    fn write_out(&mut self, out: &mut Vec<u8>) -> Result<()> {
        while let Some(f) = self.frames.last_mut() {
            let (shape, start) = (f.shape, f.start);
            let Some(&node) = self.order.get(f.next) else {
                let (order, ends) = (f.order, f.ends);
                let n = self.order.len() - order;
                self.ends[ends..]
                    .iter()
                    .for_each(|e| out.extend_from_slice(&e.to_le_bytes()));
                let n = if shape == Shape::Object { n / 2 } else { n };
                out.extend_from_slice(&trailer(shape, n));
                self.order.truncate(order);
                self.ends.truncate(ends);
                self.frames.pop();
                if let Some(around) = self.frames.last() {
                    let end = end_of(out.len() - around.start, Tag::Container, around.shape)?;
                    self.ends.push(end);
                }
                continue;
            };
            f.next += 1;
            let item = match self.nodes[node as usize] {
                Node::Open { .. } => {
                    self.enter(node, out.len())?;
                    continue;
                }
                _ => self.own(node),
            };
            out.extend_from_slice(item.bytes);
            let end = end_of(out.len() - start, item.tag, shape)?;
            self.ends.push(end);
        }
        Ok(())
    }

    /// A whole number.
    #[inline]
    pub(crate) fn whole(&mut self, v: i64) -> Result<()> {
        let n = Numeric {
            mantissa: v.into(),
            scale: 0,
        };
        self.write(18, |own| Ok(number::pack(n, own)))
    }

    /// A number in JSON's syntax.
    #[inline]
    pub fn number(&mut self, text: &[u8]) -> Result<()> {
        self.write(text.len() + 18, |own| number::read(text, own))
    }
}

/// An entry of a container whose bytes end at `len`.
#[inline]
fn end_of(len: usize, tag: Tag, shape: Shape) -> Result<u32> {
    if len > MAX_BYTES {
        return Err(too_large(shape));
    }
    Ok(len as u32 | (tag as u32) << KIND_SHIFT)
}

#[cold]
pub(super) fn too_large(shape: Shape) -> ExecError {
    let of = match shape {
        Shape::Object => "object",
        _ => "array",
    };
    let message =
        format!("total size of jsonb {of} elements exceeds the maximum of {MAX_BYTES} bytes");
    ExecError::new(SqlState::ProgramLimitExceeded, message)
}

#[cold]
pub(super) fn too_long(tag: Tag) -> ExecError {
    if tag != Tag::String {
        return too_large(Shape::Array);
    }
    let detail = format!(
        "Due to an implementation restriction, jsonb strings cannot exceed {MAX_BYTES} bytes."
    );
    let message = "string too long to represent as jsonb string";
    ExecError::new(SqlState::ProgramLimitExceeded, message).with_detail(detail)
}
