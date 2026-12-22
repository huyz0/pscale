//! How documents are made: what is in one is noted in the order it comes,
//! and written once all of it is known, each byte of it once.

use super::{Item, KIND_SHIFT, MAX_BYTES, Shape, Tag, key_order, number, trailer};
use crate::error::{ExecError, Result, SqlState};
use crate::eval::room::Room;
use crate::func::kernel::{Out, one};
use crate::memory::MemoryBudget;
use crate::types::{Datum, TypeKind};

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
}

impl<'a, 'b> Builder<'a, 'b> {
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
        self.counted = self.own.capacity();
        let each = 3 * std::mem::size_of::<Node<'_>>() / 2;
        self.room.fit(nodes * each + self.counted)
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
        self.write(|own| {
            own.extend_from_slice(item.bytes);
            Ok(item.tag)
        })
    }

    /// The same, of the bytes `f` writes.
    #[inline]
    pub(crate) fn write(&mut self, f: impl FnOnce(&mut Vec<u8>) -> Result<Tag>) -> Result<()> {
        let from = self.own.len();
        let tag = f(&mut self.own)?;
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
                self.enter(0, out.len());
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
    fn enter(&mut self, node: u32, start: usize) {
        let Node::Open { shape, end } = self.nodes[node as usize] else {
            return;
        };
        let order = self.order.len();
        let mut at = node + 1;
        if shape == Shape::Object {
            self.list_pairs(at, end);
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
    }

    /// An object's keys in order, then their values; of equal keys the last.
    fn list_pairs(&mut self, mut at: u32, end: u32) {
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
            pairs.dedup_by(|b, a| self.own(a.0).bytes == self.own(b.0).bytes);
        }
        self.order.extend(pairs.iter().map(|p| p.0));
        self.order.extend(pairs.iter().map(|p| p.1));
        self.pairs = pairs;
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
                    self.enter(node, out.len());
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

    /// A number in JSON's syntax.
    #[inline]
    pub fn number(&mut self, text: &[u8]) -> Result<()> {
        self.write(|own| number::read(text, own))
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
