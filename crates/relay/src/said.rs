//! What two nodes say to each other on a session's channel.
//!
//! The node that holds the client begins with a [`Hello`]. After it, each of its messages is the
//! client's next bytes as they came. The other node's messages are the session's output with a
//! [`Trailer`] behind it, so that neither side copies what it passes on.

use pscale_wire::read::Reader;
use pscale_wire::startup::Startup;
use pscale_wire::{Block, Portable, Resume, TxStatus};

/// The first message on a channel.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Hello {
    /// Run this session.
    Session {
        pid: u32,
        key: u32,
        startup: Startup,
        /// None if it is new.
        resume: Option<Resume>,
    },
    /// Cancel what session `pid` runs.
    Cancel {
        pid: u32,
        key: u32,
        /// Whether to pass it on if the session runs elsewhere: only the node that holds the client
        /// knows where, and no node is asked twice.
        find: bool,
    },
}

/// First bytes below this one begin the channels of a relay; whoever has others tells them so apart.
pub const KINDS: u8 = 16;
const SESSION: u8 = 1;
const CANCEL: u8 = 2;

fn put(to: &mut Vec<u8>, s: &str) {
    to.extend_from_slice(&(s.len() as u32).to_be_bytes());
    to.extend_from_slice(s.as_bytes());
}

fn text(r: &mut Reader<'_>) -> Option<String> {
    let n = r.u32().ok()?;
    let b = r.bytes(n as usize).ok()?;
    String::from_utf8(b.to_vec()).ok()
}

impl Hello {
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut to = Vec::new();
        match self {
            Hello::Session {
                pid,
                key,
                startup,
                resume,
            } => {
                to.push(SESSION);
                to.extend_from_slice(&pid.to_be_bytes());
                to.extend_from_slice(&key.to_be_bytes());
                to.extend_from_slice(&startup.minor.to_be_bytes());
                put(&mut to, &startup.user);
                put(&mut to, &startup.database);
                to.extend_from_slice(&(startup.params.len() as u32).to_be_bytes());
                for (name, value) in &startup.params {
                    put(&mut to, name);
                    put(&mut to, value);
                }
                let Some(r) = resume else {
                    to.push(0);
                    return to;
                };
                to.push(match r.block {
                    Block::None => 1,
                    Block::Lost => 2,
                    Block::Failed => 3,
                    Block::Begun => 4,
                });
                to.push(r.skip.into());
                r.portable.encode(&mut to);
            }
            Hello::Cancel { pid, key, find } => {
                to.push(CANCEL);
                to.extend_from_slice(&pid.to_be_bytes());
                to.extend_from_slice(&key.to_be_bytes());
                to.push((*find).into());
            }
        }
        to
    }

    pub(crate) fn decode(bytes: &[u8]) -> Option<Hello> {
        let mut r = Reader::new(bytes);
        let kind = r.u8().ok()?;
        let (pid, key) = (r.u32().ok()?, r.u32().ok()?);
        match kind {
            SESSION => {
                let mut startup = Startup {
                    minor: r.u16().ok()?,
                    user: text(&mut r)?,
                    database: text(&mut r)?,
                    ..Startup::default()
                };
                for _ in 0..r.u32().ok()? {
                    startup.params.push((text(&mut r)?, text(&mut r)?));
                }
                let block = match r.u8().ok()? {
                    0 => None,
                    1 => Some(Block::None),
                    2 => Some(Block::Lost),
                    3 => Some(Block::Failed),
                    4 => Some(Block::Begun),
                    _ => return None,
                };
                let resume = match block {
                    None => None,
                    Some(block) => {
                        let skip = r.u8().ok()? != 0;
                        let mut portable = Portable::default();
                        portable.apply(r.rest()).ok()?;
                        Some(Resume {
                            portable,
                            block,
                            skip,
                        })
                    }
                };
                Some(Hello::Session {
                    pid,
                    key,
                    startup,
                    resume,
                })
            }
            CANCEL => {
                let find = r.u8().ok()? != 0;
                Some(Hello::Cancel { pid, key, find })
            }
            _ => None,
        }
    }
}

/// What the bytes before a [`Trailer`] are.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Kind {
    /// Whole messages for the client.
    Output,
    /// The same, and the session is over.
    End,
    /// Nothing: this node does not serve the session's data, and has begun none.
    Refused,
    /// What the client sent and the session has not handled: it cannot go on here, and had nothing
    /// under way.
    Moved,
}

/// The end of each message from the node that runs a session.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Trailer {
    pub(crate) kind: Kind,
    /// The status in the `ReadyForQuery` that the output ends with.
    pub(crate) ready: Option<TxStatus>,
    /// Whether messages are skipped until `Sync` since an error in the output.
    pub(crate) skipping: bool,
    /// How many `Query`s and `Sync`s are done with since the last message.
    pub(crate) settled: u32,
    /// How many bytes before this are changes of what the session takes along.
    pub(crate) state: u32,
}

/// The bytes a trailer takes.
const TRAILER: usize = 11;

impl Trailer {
    pub(crate) const fn of(kind: Kind) -> Self {
        Trailer {
            kind,
            ready: None,
            skipping: false,
            settled: 0,
            state: 0,
        }
    }

    pub(crate) fn encode(&self) -> [u8; TRAILER] {
        let mut b = [0; TRAILER];
        b[..4].copy_from_slice(&self.state.to_be_bytes());
        b[4..8].copy_from_slice(&self.settled.to_be_bytes());
        b[8] = self.skipping.into();
        b[9] = self.ready.map_or(0, |s| s as u8);
        b[10] = self.kind as u8;
        b
    }

    /// The output, the changes of state, and the trailer.
    pub(crate) fn split(message: &[u8]) -> Option<(&[u8], &[u8], Trailer)> {
        let (rest, b) = message.split_last_chunk::<TRAILER>()?;
        let t = Trailer {
            state: u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
            settled: u32::from_be_bytes([b[4], b[5], b[6], b[7]]),
            skipping: b[8] != 0,
            ready: match b[9] {
                0 => None,
                b'I' => Some(TxStatus::Idle),
                b'T' => Some(TxStatus::InBlock),
                b'E' => Some(TxStatus::Failed),
                _ => return None,
            },
            kind: match b[10] {
                0 => Kind::Output,
                1 => Kind::End,
                2 => Kind::Refused,
                3 => Kind::Moved,
                _ => return None,
            },
        };
        let at = rest.len().checked_sub(t.state as usize)?;
        Some((&rest[..at], &rest[at..], t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hellos() -> Vec<Hello> {
        let startup = Startup {
            minor: 2,
            user: "u".into(),
            database: "d".into(),
            params: vec![("a".into(), "b".into()), ("c".into(), String::new())],
            protocol_options: Vec::new(),
        };
        let session = |resume| Hello::Session {
            pid: 1 << 21 | 5,
            key: 7,
            startup: startup.clone(),
            resume,
        };
        let mut portable = Portable::default();
        portable.apply(b"C\0\0\0\0S\0\0\0\x01x").unwrap();
        let resumed = |block, skip| {
            let portable = portable.clone();
            Some(Resume {
                portable,
                block,
                skip,
            })
        };
        vec![
            session(None),
            session(resumed(Block::None, true)),
            session(resumed(Block::Lost, false)),
            session(resumed(Block::Failed, false)),
            session(resumed(Block::Begun, false)),
            Hello::Cancel {
                pid: 3,
                key: 4,
                find: true,
            },
            Hello::Cancel {
                pid: 3,
                key: 4,
                find: false,
            },
        ]
    }

    #[test]
    fn a_hello_reads_as_it_was_written_and_never_in_part() {
        for h in hellos() {
            let bytes = h.encode();
            assert_eq!(Hello::decode(&bytes), Some(h.clone()));
            for n in 0..bytes.len() {
                assert_ne!(Hello::decode(&bytes[..n]), Some(h.clone()));
            }
        }
        assert_eq!(Hello::decode(&[9; 20]), None);
    }

    #[test]
    fn a_trailer_reads_as_it_was_written() {
        let all = [Kind::Output, Kind::End, Kind::Refused, Kind::Moved];
        let ready = [
            None,
            Some(TxStatus::Idle),
            Some(TxStatus::InBlock),
            Some(TxStatus::Failed),
        ];
        for (kind, ready) in all.into_iter().zip(ready) {
            let t = Trailer {
                ready,
                skipping: ready.is_none(),
                settled: 70_000,
                state: 2,
                ..Trailer::of(kind)
            };
            let message = [b"output", &b"st"[..], &t.encode()].concat();
            assert_eq!(
                Trailer::split(&message),
                Some((&b"output"[..], &b"st"[..], t))
            );
            assert_eq!(Trailer::split(&message[message.len() - TRAILER..]), None);
        }
        for (at, b) in [(9, b'?'), (10, 4)] {
            let mut bytes = Trailer::of(Kind::Output).encode();
            bytes[at] = b;
            assert_eq!(Trailer::split(&bytes), None);
        }
        assert_eq!(Trailer::split(&[0; TRAILER - 1]), None);
    }
}
