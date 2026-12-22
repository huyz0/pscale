//! What goes over a connection: a head of nine bytes (length, kind, channel) and up to
//! [`MAX_PAYLOAD`] more.

use std::fmt;

/// The bytes before a payload.
pub(crate) const HEAD: usize = 9;
/// The longest payload. Longer messages take several frames, so that others get between them.
pub(crate) const MAX_PAYLOAD: usize = 64 << 10;

/// What a frame is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Kind {
    /// Who the sender is; the first frame each way.
    Greeting = 1,
    /// The connection is refused, and why.
    Refused = 2,
    /// Of a message outside any channel, not its end.
    MessagePart = 3,
    /// Its end.
    Message = 4,
    /// The sender opens this channel.
    Open = 5,
    /// Of a channel's message, not its end.
    DataPart = 6,
    /// Its end.
    Data = 7,
    /// The sender says no more on this channel.
    End = 8,
    /// The sender has let go of this channel.
    Reset = 9,
    /// So many more bytes may be sent on this channel.
    Credit = 10,
    /// Nothing, to show that the sender lives.
    Alive = 11,
}

impl Kind {
    const ALL: [Kind; 11] = [
        Kind::Greeting,
        Kind::Refused,
        Kind::MessagePart,
        Kind::Message,
        Kind::Open,
        Kind::DataPart,
        Kind::Data,
        Kind::End,
        Kind::Reset,
        Kind::Credit,
        Kind::Alive,
    ];
}

/// Bytes that no peer of this version sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Malformed {
    /// A frame of no known kind.
    Kind(u8),
    /// A frame longer than any is.
    Length(u32),
    /// A frame of a kind that has no place here, or whose payload is not what the kind's is.
    Unexpected(u8),
    /// A message longer than the settings allow.
    TooLong,
    /// More channels than it may open, again and again.
    TooMany,
    /// More on a channel than its credit.
    OverCredit,
}

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Malformed::Kind(k) => write!(f, "a frame of unknown kind {k}"),
            Malformed::Length(n) => write!(f, "a frame of {n} bytes"),
            Malformed::Unexpected(k) => write!(f, "a frame of kind {k} that has no place there"),
            Malformed::TooLong => write!(f, "a message over the limit"),
            Malformed::TooMany => write!(f, "too many channels"),
            Malformed::OverCredit => write!(f, "more bytes than were allowed on a channel"),
        }
    }
}

impl std::error::Error for Malformed {}

/// The head of a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Head {
    pub kind: Kind,
    pub channel: u32,
    pub len: usize,
}

impl Head {
    /// The head that `buf` begins with, none if it is not all there yet.
    pub fn read(buf: &[u8]) -> Result<Option<Head>, Malformed> {
        let Some(head) = buf.first_chunk::<HEAD>() else {
            return Ok(None);
        };
        let [l0, l1, l2, l3, kind, c0, c1, c2, c3] = *head;
        let len = u32::from_be_bytes([l0, l1, l2, l3]);
        let known = Kind::ALL.get(usize::from(kind).wrapping_sub(1));
        let kind = *known.ok_or(Malformed::Kind(kind))?;
        if len as usize > MAX_PAYLOAD {
            return Err(Malformed::Length(len));
        }
        Ok(Some(Head {
            kind,
            channel: u32::from_be_bytes([c0, c1, c2, c3]),
            len: len as usize,
        }))
    }
}

/// Appends a frame. `payload` is at most [`MAX_PAYLOAD`] long.
pub(crate) fn put(out: &mut Vec<u8>, kind: Kind, channel: u32, payload: &[u8]) {
    debug_assert!(payload.len() <= MAX_PAYLOAD);
    out.reserve(HEAD + payload.len());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.push(kind as u8);
    out.extend_from_slice(&channel.to_be_bytes());
    out.extend_from_slice(payload);
}

/// Appends a message as frames of `part`, the last one of `end`.
pub(crate) fn put_message(out: &mut Vec<u8>, part: Kind, end: Kind, channel: u32, msg: &[u8]) {
    let mut rest = msg;
    while let Some((head, tail)) = rest.split_at_checked(MAX_PAYLOAD)
        && !tail.is_empty()
    {
        put(out, part, channel, head);
        rest = tail;
    }
    put(out, end, channel, rest);
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn frames(mut b: &[u8]) -> Result<Vec<(Head, &[u8])>, Malformed> {
        let mut all = Vec::new();
        while let Some(h) = Head::read(b)? {
            let Some((payload, rest)) = b[HEAD..].split_at_checked(h.len) else {
                break;
            };
            all.push((h, payload));
            b = rest;
        }
        Ok(all)
    }

    #[test]
    fn every_kind_reads_as_it_was_written() {
        for (i, kind) in Kind::ALL.into_iter().enumerate() {
            assert_eq!(kind as usize, i + 1);
            let mut b = Vec::new();
            put(&mut b, kind, 0x0102_0304, b"xyz");
            let h = Head {
                kind,
                channel: 0x0102_0304,
                len: 3,
            };
            assert_eq!(frames(&b), Ok(vec![(h, &b"xyz"[..])]));
            for cut in 0..HEAD {
                assert_eq!(Head::read(&b[..cut]), Ok(None));
            }
        }
    }

    #[test]
    fn what_no_peer_sends_is_refused() {
        for kind in [0, 12, 255] {
            let b = [0, 0, 0, 0, kind, 0, 0, 0, 0];
            assert_eq!(Head::read(&b), Err(Malformed::Kind(kind)));
        }
        let head = |n: u32| {
            let [a, b, c, d] = n.to_be_bytes();
            Head::read(&[a, b, c, d, 11, 0, 0, 0, 0])
        };
        assert_eq!(head(MAX_PAYLOAD as u32).unwrap().unwrap().len, MAX_PAYLOAD);
        let over = MAX_PAYLOAD as u32 + 1;
        assert_eq!(head(over), Err(Malformed::Length(over)));
    }

    #[test]
    fn a_message_is_cut_only_where_it_must() {
        for (len, parts) in [
            (0, 1),
            (1, 1),
            (MAX_PAYLOAD, 1),
            (MAX_PAYLOAD + 1, 2),
            (2 * MAX_PAYLOAD, 2),
            (2 * MAX_PAYLOAD + 1, 3),
        ] {
            let msg: Vec<u8> = (0..len).map(|i| i as u8).collect();
            let mut b = Vec::new();
            put_message(&mut b, Kind::DataPart, Kind::Data, 7, &msg);
            let all = frames(&b).unwrap();
            assert_eq!(all.len(), parts, "{len}");
            let (last, before) = all.split_last().unwrap();
            assert_eq!(last.0.kind, Kind::Data);
            assert!(before.iter().all(|(h, _)| h.kind == Kind::DataPart));
            assert!(all.iter().all(|(h, _)| h.channel == 7));
            let joined: Vec<u8> = all.iter().flat_map(|(_, p)| p.iter().copied()).collect();
            assert_eq!(joined, msg);
        }
    }

    proptest! {
        #[test]
        fn random_bytes_never_ask_for_more_than_a_frame(b in prop::collection::vec(any::<u8>(), 0..64)) {
            if let Ok(Some(h)) = Head::read(&b) {
                prop_assert!(h.len <= MAX_PAYLOAD);
            }
        }
    }
}
