//! What a client sent and has no answer to, told from the headers of its messages alone.

use std::collections::VecDeque;

use pscale_wire::{Out, PgError, TxStatus};

/// Messages without an answer that call for one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Owed {
    /// A `Query` or `FunctionCall`: a `ReadyForQuery` answers it.
    Query,
    /// A `Sync`, which one answers too.
    Sync,
    /// Any number of the extended protocol's in a row. An error to one of them has the rest skipped
    /// until `Sync`.
    Extended,
}

/// Follows what goes to a session and what comes back.
#[derive(Clone, Default, Debug)]
pub(crate) struct Track {
    /// A header that came in part.
    head: Vec<u8>,
    /// Bytes still to come of the message whose header came last.
    left: usize,
    owed: VecDeque<Owed>,
    /// The client was sent an error after which messages are skipped until `Sync`.
    skipping: bool,
    /// A length no message has: the session closes the connection over it.
    broken: bool,
}

/// How a client's connection stands after its session was lost.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Lost {
    /// Whether anything was under way.
    pub(crate) under_way: bool,
    /// Whether messages are skipped until `Sync`.
    pub(crate) skip: bool,
    /// Bytes to come from the client of a message that is answered already.
    pub(crate) discard: usize,
    /// The first bytes of a header, sent to the old session: the next one has not seen them.
    pub(crate) head: Vec<u8>,
}

impl Track {
    /// A session's that goes on, skipping messages until `Sync` if `skipping`.
    pub(crate) fn resumed(skipping: bool) -> Self {
        Track {
            skipping,
            ..Track::default()
        }
    }

    /// Whether the next byte begins a message that nothing before it bears on.
    pub(crate) fn is_fresh(&self) -> bool {
        self.is_settled() && self.head.is_empty() && self.left == 0 && !self.skipping
    }

    /// Whether everything sent has its answer.
    pub(crate) fn is_settled(&self) -> bool {
        self.owed.is_empty()
    }

    /// The client's next bytes, just before they are sent on.
    pub(crate) fn sent(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() && !self.broken {
            if self.left > 0 {
                let n = self.left.min(bytes.len());
                self.left -= n;
                bytes = &bytes[n..];
                continue;
            }
            let take = (5 - self.head.len()).min(bytes.len());
            // Nearly always the whole header is here.
            let h: [u8; 5] = if take == 5 {
                bytes[..5].try_into().expect("five bytes")
            } else {
                self.head.extend_from_slice(&bytes[..take]);
                match self.head.as_slice().try_into() {
                    Ok(h) => h,
                    Err(_) => return,
                }
            };
            self.head.clear();
            bytes = &bytes[take..];
            match u32::from_be_bytes([h[1], h[2], h[3], h[4]]).checked_sub(4) {
                Some(n) => self.left = n as usize,
                None => self.broken = true,
            }
            self.message(h[0]);
        }
    }

    fn message(&mut self, tag: u8) {
        match tag {
            b'Q' | b'F' => self.owed.push_back(Owed::Query),
            b'S' => self.owed.push_back(Owed::Sync),
            b'P' | b'B' | b'D' | b'E' | b'C' if self.owed.back() != Some(&Owed::Extended) => {
                self.owed.push_back(Owed::Extended);
            }
            _ => {}
        }
    }

    /// `settled` more messages that a `ReadyForQuery` answers are done with, and the session skips
    /// until `Sync` from now on, or no more, if that is told.
    pub(crate) fn answered(&mut self, settled: u32, skipping: Option<bool>) {
        for _ in 0..settled {
            while self.owed.pop_front() == Some(Owed::Extended) {}
        }
        if let Some(s) = skipping {
            self.skipping = s;
        }
    }

    /// The session is lost: writes to `out` an answer to all that has none, `error` for each and a
    /// `ReadyForQuery` with `status` where one is due.
    pub(crate) fn lose(&mut self, out: &mut Out, error: &PgError, status: TxStatus) -> Lost {
        let under_way = !self.owed.is_empty();
        for o in self.owed.drain(..) {
            match o {
                Owed::Sync => {
                    self.skipping = false;
                    out.ready(status);
                }
                // Skipped: it gets no answer (`ignore_till_sync`).
                _ if self.skipping => {}
                Owed::Query => {
                    out.error(error);
                    out.ready(status);
                }
                Owed::Extended => {
                    out.error(error);
                    self.skipping = true;
                }
            }
        }
        let was = std::mem::take(self);
        Lost {
            under_way,
            skip: was.skipping,
            discard: was.left,
            head: was.head,
        }
    }
}

#[cfg(test)]
mod tests;
