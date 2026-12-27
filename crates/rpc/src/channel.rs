//! One side of a channel.

use std::fmt;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use bytes::Bytes;
use tokio::sync::Mutex;

use crate::conn::{Conn, Gone, Look};

/// The channel or its connection is gone, or the peer broke its rules. What was sent may have
/// arrived or not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lost {
    /// The peer let go, or cannot be reached.
    Gone,
    /// It sent a message over the limit.
    TooLong,
}

impl fmt::Display for Lost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Lost::Gone => "the connection to another node is lost",
            Lost::TooLong => "another node sent a message over the limit",
        })
    }
}

impl std::error::Error for Lost {}

impl From<Gone> for Lost {
    fn from(g: Gone) -> Self {
        match g {
            Gone::Lost => Lost::Gone,
            Gone::TooLong => Lost::TooLong,
        }
    }
}

/// Messages both ways between two nodes, in order. Dropped, it tells the other side, which sees
/// [`Lost`]; after both sides [`finish`](Channel::finish)ed there is nothing to tell.
///
/// Any of its futures may be dropped. Then nothing received is lost, but a message whose
/// [`send`](Channel::send) was dropped may have gone in part, so nothing can follow it.
#[derive(Debug)]
pub struct Channel {
    conn: Arc<Conn>,
    id: u32,
    /// Held while a message goes out: the parts of two would be read as one.
    sending: Mutex<()>,
    /// Whether the other side may hear later that this one let go.
    later: AtomicBool,
}

impl Channel {
    pub(crate) fn new(conn: Arc<Conn>, id: u32) -> Self {
        Self {
            conn,
            id,
            sending: Mutex::const_new(()),
            later: AtomicBool::new(false),
        }
    }

    async fn until<T>(
        &self,
        mut look: impl FnMut(&Conn) -> Result<Look<T>, Gone>,
    ) -> Result<T, Lost> {
        let mut news = match look(&self.conn)? {
            Look::Is(v) => return Ok(v),
            Look::Wait(n) => n,
        };
        loop {
            let next = {
                let mut told = pin!(news.notified());
                // From here on no change is missed; what changed before, the look sees.
                told.as_mut().enable();
                match look(&self.conn)? {
                    Look::Is(v) => return Ok(v),
                    Look::Wait(n) if Arc::ptr_eq(&n, &news) => {
                        told.await;
                        n
                    }
                    Look::Wait(n) => n,
                }
            };
            news = next;
        }
    }

    /// Sends a message, waiting while the other side has too much that it has not taken.
    pub async fn send(&self, msg: &[u8]) -> Result<(), Lost> {
        let _one = self.sending.lock().await;
        let mut sent = Sent(self, 0);
        let r = self.until(|c| c.send(self.id, msg, &mut sent.1)).await;
        // It ended by itself: if the peer left, what it said before can still be read.
        sent.1 = 0;
        r
    }

    /// The next message, none once the other side finished. One longer than `max` ends it.
    pub async fn recv(&self, max: usize) -> Result<Option<Bytes>, Lost> {
        self.until(|c| c.recv(self.id, max)).await
    }

    /// Waits until the other side has let go, or both have finished.
    pub async fn gone(&self) {
        let _ = self.until(|c| Ok::<_, Gone>(c.is_gone(self.id))).await;
    }

    /// Whether something came that was not received yet, a message or its first part, or the other side let go.
    pub fn has_news(&self) -> bool {
        self.conn.has_news(self.id)
    }

    /// Nothing at the other side waits for this one to let go: dropped, it says so along with the
    /// next frame to that node, or at the next [`Network::push`](crate::Network::push). That one is for
    /// the side that opened the channel: from the other it goes with the next frame of any kind, and
    /// the last of those is what says every few seconds that the node lives.
    pub fn leave_later(&self) {
        self.later.store(true, Ordering::Relaxed);
    }

    /// A number that the user of these channels finds out of the other node once: all channels of one
    /// connection share it, and so it is asked anew of a node that was started again.
    pub fn note(&self) -> &OnceLock<u32> {
        &self.conn.note
    }

    /// Says that this side sends no more.
    pub fn finish(&self) {
        self.conn.finish(self.id);
    }
}

/// How much of a message has gone. Dropped in the middle of one, it lets go of the channel, or the
/// next message would be read as the rest of this one.
struct Sent<'a>(&'a Channel, usize);

impl Drop for Sent<'_> {
    fn drop(&mut self) {
        if self.1 > 0 {
            self.0.conn.close(self.0.id, false);
        }
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.conn.close(self.id, self.later.load(Ordering::Relaxed));
    }
}
