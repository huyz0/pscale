//! A [`Batch`] as one node sends it to another. Integers are big-endian.
//!
//! `format u8`, then for each envelope `group u64 | term u64 | epoch u64 | kind u8` and the fields of
//! the message in the order [`Body`] has them; a list or a set is `count u32` and its items; an entry is
//! `term u64 | kind u8 | len u32 | data`, or its membership in place of `data`. Entries follow each other
//! from the index after `prev_index`, so none carries its own.
//!
//! Neither end is written: the connection proves who sends, so nobody can speak for another.

use std::sync::Arc;

use bytes::{Buf, Bytes};
use pscale_raft::{Base, Body, Entry, EntryKind, Index, MAX_VOTERS, Membership, Message, NodeId};

use crate::{Batch, Envelope};

/// The format this code writes and reads.
const FORMAT: u8 = 2;

/// The bytes are not a batch of this format: the peer is broken or runs another version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotABatch;

impl std::fmt::Display for NotABatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("not a batch of log messages in a known format")
    }
}

impl std::error::Error for NotABatch {}

const NORMAL: u8 = 0;
const NOOP: u8 = 1;
const CONFIG: u8 = 2;

fn put(out: &mut Vec<u8>, all: &[u64]) {
    all.iter()
        .for_each(|n| out.extend_from_slice(&n.to_be_bytes()));
}

fn put_len(out: &mut Vec<u8>, n: usize) {
    let n = u32::try_from(n).expect("a list or an entry under 4 GiB");
    out.extend_from_slice(&n.to_be_bytes());
}

fn put_nodes<'a>(out: &mut Vec<u8>, nodes: impl ExactSizeIterator<Item = &'a NodeId>) {
    put_len(out, nodes.len());
    nodes.for_each(|n| put(out, &[*n]));
}

fn put_entries(out: &mut Vec<u8>, prev: Index, entries: &[Entry]) {
    put_len(out, entries.len());
    for (i, e) in entries.iter().enumerate() {
        debug_assert_eq!(e.index, prev + 1 + i as u64, "entries follow each other");
        put(out, &[e.term]);
        match &e.kind {
            EntryKind::Normal => {
                out.push(NORMAL);
                put_len(out, e.data.len());
                out.extend_from_slice(&e.data);
            }
            EntryKind::Noop => out.push(NOOP),
            EntryKind::Config(m) => {
                out.push(CONFIG);
                put_membership(out, m);
            }
        }
    }
}

/// Writes `batch` to `out`, which it empties first.
pub fn encode(batch: &Batch, out: &mut Vec<u8>) {
    let entry = |e: &Entry| e.data.len() + 13;
    let size = |e: &Envelope| match &e.msg.body {
        Body::Append { entries, .. } => entries.iter().map(entry).sum(),
        Body::Adopt { entries, .. } => entries.iter().map(entry).sum(),
        _ => 0,
    };
    out.clear();
    out.reserve(1 + batch.iter().map(|e| 64 + size(e)).sum::<usize>());
    out.push(FORMAT);
    for Envelope { group, msg } in batch {
        put(out, &[*group, msg.term, msg.epoch]);
        put_body(out, &msg.body);
    }
}

fn put_membership(out: &mut Vec<u8>, m: &Membership) {
    for set in [&m.voters, &m.outgoing, &m.learners] {
        put_nodes(out, set.iter());
    }
}

fn put_base(out: &mut Vec<u8>, base: &Base) {
    put(out, &[base.index, base.term]);
    put_membership(out, &base.membership);
    put(out, &[base.conf_index]);
}

fn put_body(out: &mut Vec<u8>, body: &Body) {
    match body {
        &Body::PreVote {
            last_term,
            last_index,
        } => {
            out.push(0);
            put(out, &[last_term, last_index]);
        }
        &Body::PreVoteResp { granted } => out.extend([1, granted.into()]),
        &Body::Vote {
            last_term,
            last_index,
            transfer,
        } => {
            out.push(2);
            put(out, &[last_term, last_index]);
            out.push(transfer.into());
        }
        &Body::VoteResp { granted } => out.extend([3, granted.into()]),
        Body::Append {
            prev_index,
            prev_term,
            entries,
            commit,
            ctx,
        } => {
            out.push(4);
            put(out, &[*prev_index, *prev_term]);
            put_entries(out, *prev_index, entries);
            put(out, &[*commit, *ctx]);
        }
        &Body::AppendResp { reject, index, ctx } => {
            out.extend([5, reject.into()]);
            put(out, &[index, ctx]);
        }
        Body::TimeoutNow => out.push(6),
        &Body::Promise { epoch } => {
            out.push(7);
            put(out, &[epoch]);
        }
        &Body::Report {
            epoch,
            last_term,
            last_index,
            commit,
        } => {
            out.push(8);
            put(out, &[epoch, last_term, last_index, commit]);
        }
        Body::AdoptFrom {
            epoch,
            last_term,
            last_index,
            targets,
            recoverer,
        } => {
            out.push(9);
            put(out, &[*epoch, *last_term, *last_index]);
            put_len(out, targets.len());
            targets.iter().for_each(|&(n, i)| put(out, &[n, i]));
            put(out, &[*recoverer]);
        }
        Body::Adopt {
            epoch,
            prev_index,
            prev_term,
            entries,
            last_index,
            recoverer,
            base,
        } => {
            out.push(10);
            put(out, &[*epoch, *prev_index, *prev_term]);
            put_entries(out, *prev_index, entries);
            put(out, &[*last_index, *recoverer]);
            out.push(base.is_some().into());
            base.iter().for_each(|b| put_base(out, b));
        }
        &Body::Adopted { epoch, last_index } => {
            out.push(11);
            put(out, &[epoch, last_index]);
        }
        &Body::AdoptFailed { epoch } => {
            out.push(12);
            put(out, &[epoch]);
        }
        Body::Install {
            epoch,
            voters,
            leader,
            term,
        } => {
            out.push(13);
            put(out, &[*epoch]);
            put_nodes(out, voters.iter());
            put(out, &[*leader, *term]);
        }
        &Body::Installed { epoch } => {
            out.push(14);
            put(out, &[epoch]);
        }
        Body::Reset { base, ctx } => {
            out.push(17);
            put_base(out, base);
            put(out, &[*ctx]);
        }
        &Body::Refused { epoch } => {
            out.push(18);
            put(out, &[epoch]);
        }
        &Body::Release { through } => {
            out.push(19);
            put(out, &[through]);
        }
        Body::Admit {
            membership,
            conf_index,
        } => {
            out.push(20);
            put_membership(out, membership);
            put(out, &[*conf_index]);
        }
        &Body::Ask { epoch } => {
            out.push(15);
            put(out, &[epoch]);
        }
        &Body::Willing { epoch } => {
            out.push(16);
            put(out, &[epoch]);
        }
    }
}

/// The batch in `bytes`, which `from` sent to `to`. The entries share the memory of `bytes`; what is
/// allocated beside it is bounded by a small multiple of its length, since each item takes some of it.
pub fn decode(from: NodeId, to: NodeId, bytes: Bytes) -> Result<Batch, NotABatch> {
    let mut r = Reader(bytes);
    if r.u8()? != FORMAT {
        return Err(NotABatch);
    }
    let mut batch = Batch::new();
    while r.0.has_remaining() {
        let (group, term, epoch) = (r.u64()?, r.u64()?, r.u64()?);
        let body = r.body()?;
        let msg = Message {
            from,
            to,
            term,
            epoch,
            body,
        };
        batch.push(Envelope { group, msg });
    }
    Ok(batch)
}

struct Reader(Bytes);

type Read<T> = Result<T, NotABatch>;

impl Reader {
    fn u8(&mut self) -> Read<u8> {
        self.0.try_get_u8().map_err(|_| NotABatch)
    }

    fn u64(&mut self) -> Read<u64> {
        self.0.try_get_u64().map_err(|_| NotABatch)
    }

    fn bool(&mut self) -> Read<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(NotABatch),
        }
    }

    /// How many items of at least `least` bytes follow.
    fn len(&mut self, least: usize) -> Read<usize> {
        let n = self.0.try_get_u32().map_err(|_| NotABatch)? as usize;
        if n > self.0.remaining() / least {
            return Err(NotABatch);
        }
        Ok(n)
    }

    fn nodes<C: FromIterator<NodeId>>(&mut self) -> Read<C> {
        (0..self.len(8)?).map(|_| self.u64()).collect()
    }

    fn entries<C: FromIterator<Entry>>(&mut self, prev: Index) -> Read<C> {
        let n = self.len(9)?;
        if n == 0 {
            return Ok(std::iter::empty().collect());
        }
        let last = prev.checked_add(n as u64).ok_or(NotABatch)?;
        let from = last - n as u64 + 1;
        (0..n as u64).map(|i| self.entry(from + i)).collect()
    }

    fn membership(&mut self) -> Read<Membership> {
        Ok(Membership {
            voters: self.nodes()?,
            outgoing: self.nodes()?,
            learners: self.nodes()?,
        })
    }

    fn base(&mut self) -> Read<Base> {
        let base = Base {
            index: self.u64()?,
            term: self.u64()?,
            membership: self.voted_membership()?,
            conf_index: self.u64()?,
        };
        // It is written to the log as it is: one that no log can begin at is refused here.
        if base.index == Index::MAX {
            return Err(NotABatch);
        }
        Ok(base)
    }

    /// The membership a voter is to be of.
    fn voted_membership(&mut self) -> Read<Membership> {
        let m = self.membership()?;
        let too_many = m.voters.len().max(m.outgoing.len()) > MAX_VOTERS;
        if m.voters.is_empty() || too_many {
            return Err(NotABatch);
        }
        Ok(m)
    }

    fn entry(&mut self, index: Index) -> Read<Entry> {
        let (term, mut data) = (self.u64()?, Bytes::new());
        let kind = match self.u8()? {
            NORMAL => {
                let n = self.len(1)?;
                data = self.0.split_to(n);
                EntryKind::Normal
            }
            NOOP => EntryKind::Noop,
            CONFIG => EntryKind::Config(self.membership()?),
            _ => return Err(NotABatch),
        };
        Ok(Entry {
            term,
            index,
            kind,
            data,
        })
    }

    // The fields are read in the order they are written in.
    fn body(&mut self) -> Read<Body> {
        Ok(match self.u8()? {
            0 => Body::PreVote {
                last_term: self.u64()?,
                last_index: self.u64()?,
            },
            1 => Body::PreVoteResp {
                granted: self.bool()?,
            },
            2 => Body::Vote {
                last_term: self.u64()?,
                last_index: self.u64()?,
                transfer: self.bool()?,
            },
            3 => Body::VoteResp {
                granted: self.bool()?,
            },
            4 => {
                let (prev_index, prev_term) = (self.u64()?, self.u64()?);
                Body::Append {
                    prev_index,
                    prev_term,
                    entries: self.entries::<Arc<[Entry]>>(prev_index)?,
                    commit: self.u64()?,
                    ctx: self.u64()?,
                }
            }
            5 => Body::AppendResp {
                reject: self.bool()?,
                index: self.u64()?,
                ctx: self.u64()?,
            },
            6 => Body::TimeoutNow,
            7 => Body::Promise { epoch: self.u64()? },
            8 => Body::Report {
                epoch: self.u64()?,
                last_term: self.u64()?,
                last_index: self.u64()?,
                commit: self.u64()?,
            },
            9 => Body::AdoptFrom {
                epoch: self.u64()?,
                last_term: self.u64()?,
                last_index: self.u64()?,
                targets: (0..self.len(16)?)
                    .map(|_| Ok((self.u64()?, self.u64()?)))
                    .collect::<Read<_>>()?,
                recoverer: self.u64()?,
            },
            10 => {
                let (epoch, prev_index, prev_term) = (self.u64()?, self.u64()?, self.u64()?);
                Body::Adopt {
                    epoch,
                    prev_index,
                    prev_term,
                    entries: self.entries(prev_index)?,
                    last_index: self.u64()?,
                    recoverer: self.u64()?,
                    base: if self.bool()? {
                        Some(self.base()?)
                    } else {
                        None
                    },
                }
            }
            11 => Body::Adopted {
                epoch: self.u64()?,
                last_index: self.u64()?,
            },
            12 => Body::AdoptFailed { epoch: self.u64()? },
            13 => Body::Install {
                epoch: self.u64()?,
                voters: self.nodes()?,
                leader: self.u64()?,
                term: self.u64()?,
            },
            14 => Body::Installed { epoch: self.u64()? },
            15 => Body::Ask { epoch: self.u64()? },
            16 => Body::Willing { epoch: self.u64()? },
            17 => Body::Reset {
                base: self.base()?,
                ctx: self.u64()?,
            },
            18 => Body::Refused { epoch: self.u64()? },
            19 => Body::Release {
                through: self.u64()?,
            },
            20 => Body::Admit {
                membership: self.voted_membership()?,
                conf_index: self.u64()?,
            },
            _ => return Err(NotABatch),
        })
    }
}
