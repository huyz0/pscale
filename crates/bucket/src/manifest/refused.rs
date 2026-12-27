//! What a manifest says of files that did not pass their check (decision OQ-121): so that the node which
//! leads next knows of it.
//!
//! `count u8 | (work u8, node u64, times u32)*`.

use super::{Manifest, Reader};

/// The most notes a manifest keeps: past them the oldest goes.
pub const MAX_REFUSED: usize = 16;
/// The most bytes they take.
pub(super) const MAX_BYTES: usize = 1 + 13 * MAX_REFUSED;

/// What a file was written for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    /// To take rows out of memory.
    Fold = 1,
    /// To take the place of other files.
    Merge = 2,
}

/// A node's files for one kind of work that did not pass, since one last did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refused {
    /// The work.
    pub work: Work,
    /// The node.
    pub node: u64,
    /// How often in a row.
    pub times: u32,
}

impl Manifest {
    /// Notes that a file `node` wrote for `work` did not pass; how often in a row by now.
    pub fn refuse(&mut self, work: Work, node: u64) -> u32 {
        let was = |r: &&mut Refused| (r.work, r.node) == (work, node);
        if let Some(r) = self.refused.iter_mut().find(was) {
            r.times = r.times.saturating_add(1);
            return r.times;
        }
        if self.refused.len() == MAX_REFUSED {
            self.refused.remove(0);
        }
        let times = 1;
        self.refused.push(Refused { work, node, times });
        times
    }

    /// Files for `work` pass again.
    pub fn passed(&mut self, work: Work) {
        self.refused.retain(|r| r.work != work);
    }
}

pub(super) fn encode(all: &[Refused], out: &mut Vec<u8>) {
    out.push(all.len() as u8);
    for r in all {
        out.push(r.work as u8);
        out.extend_from_slice(&r.node.to_be_bytes());
        out.extend_from_slice(&r.times.to_be_bytes());
    }
}

pub(super) fn decode(r: &mut Reader<'_>) -> Option<Vec<Refused>> {
    let [n] = r.take()?;
    let one = |_| {
        let work = match r.take()? {
            [1] => Work::Fold,
            [2] => Work::Merge,
            _ => return None,
        };
        let (node, times) = (r.u64()?, r.u32()?);
        Some(Refused { work, node, times })
    };
    (0..n).map(one).collect()
}
