//! The first frame each way: who sends it, and to which cluster it belongs.

use crate::NodeId;

const MAGIC: [u8; 8] = *b"pscale\0r";
/// Peers of another version are refused.
const VERSION: u16 = 1;
const LEN: usize = 8 + 2 + 1 + 8 + 8 + 32;

/// What a connection is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Purpose {
    /// Messages.
    Messages,
    /// Channels.
    Channels,
    /// Channels too, of one of the threads that relay clients.
    Lane(u8),
}

/// The most lanes a node has.
pub(crate) const LANES: u8 = 32;

impl Purpose {
    /// As it is sent.
    pub fn number(self) -> u8 {
        match self {
            Purpose::Messages => 1,
            Purpose::Channels => 2,
            Purpose::Lane(n) => 3 + n,
        }
    }

    fn of(number: u8) -> Option<Self> {
        match number {
            1 => Some(Purpose::Messages),
            2 => Some(Purpose::Channels),
            n => (n.checked_sub(3).filter(|n| *n < LANES)).map(Purpose::Lane),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Greeting {
    pub purpose: Purpose,
    pub from: NodeId,
    pub to: NodeId,
    /// What only nodes with the same key and cluster file can say.
    pub cluster: [u8; 32],
}

/// Why a greeting is refused.
pub(crate) const NOT_PSCALE: &str = "it does not speak this version of the protocol";
pub(crate) const OTHER_NODE: &str = "it takes this node for another one";
pub(crate) const OTHER_CLUSTER: &str =
    "its cluster key, cluster file or object store is another one";
pub(crate) const NOT_ITSELF: &str = "its certificate is not that of the node it says it is";
pub(crate) const CLOSED: &str = "this node stops";
pub(crate) const UNKNOWN: &str = "the cluster file does not name it";

impl Greeting {
    pub fn encode(&self) -> [u8; LEN] {
        let mut b = [0; LEN];
        b[..8].copy_from_slice(&MAGIC);
        b[8..10].copy_from_slice(&VERSION.to_be_bytes());
        b[10] = self.purpose.number();
        b[11..19].copy_from_slice(&self.from.to_be_bytes());
        b[19..27].copy_from_slice(&self.to.to_be_bytes());
        b[27..].copy_from_slice(&self.cluster);
        b
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        let b: &[u8; LEN] = b.try_into().ok()?;
        let u64_at = |i: usize| Some(u64::from_be_bytes(*b[i..].first_chunk()?));
        if b[..8] != MAGIC || b[8..10] != VERSION.to_be_bytes() {
            return None;
        }
        Some(Self {
            purpose: Purpose::of(b[10])?,
            from: u64_at(11)?,
            to: u64_at(19)?,
            cluster: *b[27..].first_chunk()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_greeting_reads_as_it_was_written_and_nothing_else_does() {
        let last = Purpose::Lane(LANES - 1);
        assert_eq!(Purpose::of(last.number() + 1), None);
        for purpose in [Purpose::Messages, Purpose::Channels, Purpose::Lane(0), last] {
            let g = Greeting {
                purpose,
                from: 3,
                to: u64::MAX,
                cluster: std::array::from_fn(|i| i as u8),
            };
            let b = g.encode();
            assert_eq!(Greeting::decode(&b), Some(g));
            assert_eq!(Greeting::decode(&b[..LEN - 1]), None);
            for at in 0..11 {
                let mut other = b;
                other[at] ^= 0x40;
                assert_eq!(Greeting::decode(&other), None, "{at}");
            }
        }
    }
}
