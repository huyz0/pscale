//! What is stored of a partition.

use super::*;

/// What makes a table a partition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    /// The table that it is a partition of.
    pub parent: u32,
    /// Which rows it has.
    pub share: Share,
    /// The indexes of the parent, each with the one of the partition that is a part of it; the primary key
    /// is among them.
    pub indexes: Vec<(u32, u32)>,
}

impl Part {
    /// The number under which the partition has the entries of index `id` of its parent.
    pub fn index(&self, id: u32) -> Option<u32> {
        let own = self.indexes.iter().find(|(of, _)| *of == id);
        own.map(|(_, own)| *own)
    }

    /// Reads a row of [`PARTS`]: the partition first.
    pub(crate) fn read(row: Vec<Datum>) -> Result<(u32, Part), Error> {
        let mut c = Cursor::new(row);
        let (id, parent) = (c.id()?, c.id()?);
        let share = Share {
            modulus: c.id()?,
            remainder: c.id()?,
        };
        if share.remainder >= share.modulus {
            return Err(corrupt());
        }
        let pairs = c.text()?;
        let pair = |p: &str| {
            let (of, own) = p.split_once(' ')?;
            Some((of.parse().ok()?, own.parse().ok()?))
        };
        let indexes = pairs
            .split_terminator(',')
            .map(|p| pair(p).ok_or_else(corrupt));
        let indexes = indexes.collect::<Result<_, _>>()?;
        Ok((
            id,
            Part {
                parent,
                share,
                indexes,
            },
        ))
    }
}
