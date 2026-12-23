//! The rules of one connection, frame by frame.

use std::task::{Context, Waker};

use super::*;

#[path = "conn_tests/bounds.rs"]
mod bounds;

const BOUNDS: Bounds = Bounds {
    queue: 1000,
    message: 200_000,
    channels: 3,
    inbox: 300_000,
};

fn conn() -> Arc<Conn> {
    Conn::new(BOUNDS, Peer::OpensChannels, Arc::default(), Arc::default())
}

/// Whose peer sends messages.
fn hearer() -> Arc<Conn> {
    Conn::new(BOUNDS, Peer::SendsMessages, Arc::default(), Arc::default())
}

fn frame(kind: Kind, channel: u32, len: usize) -> Head {
    Head { kind, channel, len }
}

/// Hands `c` a frame.
fn give(c: &Conn, kind: Kind, id: u32, payload: &[u8]) -> Result<Event, Malformed> {
    c.receive(
        frame(kind, id, payload.len()),
        Bytes::copy_from_slice(payload),
    )
}

/// Moves what `from` wrote to `to`: the frames' kinds.
fn carry(from: &Conn, to: &Conn) -> Result<Vec<(Kind, u32, usize)>, Malformed> {
    let out = from.take_out(Vec::new());
    let (mut rest, mut kinds) = (&out[..], vec![]);
    while let Some(h) = Head::read(rest)? {
        let (payload, tail) = rest[HEAD..].split_at(h.len);
        to.receive(h, Bytes::copy_from_slice(payload))?;
        kinds.push((h.kind, h.channel, h.len));
        rest = tail;
    }
    assert!(rest.is_empty());
    Ok(kinds)
}

fn is<T>(l: Result<Look<T>, Gone>) -> Option<T> {
    match l.unwrap() {
        Look::Is(v) => Some(v),
        Look::Wait(_) => None,
    }
}

fn sends(c: &Conn, id: u32, msg: &[u8]) -> bool {
    is(c.send(id, msg, &mut 0)).is_some()
}

#[test]
fn a_channel_carries_messages_both_ways_and_leaves_nothing() {
    let (a, b) = (conn(), conn());
    let id = a.open().unwrap();
    assert!(sends(&a, id, b"ask"));
    a.finish(id);
    a.finish(id);
    let kinds = [(Kind::Open, id, 0), (Kind::Data, id, 3), (Kind::End, id, 0)];
    assert_eq!(carry(&a, &b).unwrap(), kinds);
    assert_eq!(is(b.recv(id, 10)), Some(Some(Bytes::from("ask"))));
    assert_eq!(is(b.recv(id, 10)), Some(None));
    assert!(sends(&b, id, b""));
    b.finish(id);
    b.close(id, false);
    assert_eq!(carry(&b, &a).unwrap().len(), 2, "nobody is reset");
    assert_eq!(is(a.recv(id, 0)), Some(Some(Bytes::new())));
    assert_eq!(is(a.recv(id, 0)), Some(None));
    assert_eq!(a.send(id, b"more", &mut 0).err(), Some(Gone::Lost));
    a.close(id, false);
    assert!(carry(&a, &b).unwrap().is_empty());
    for c in [a, b] {
        let g = c.lock();
        assert_eq!((g.channels.len(), g.held.inbox()), (0, 0));
    }
}

#[test]
fn who_leaves_after_its_last_word_is_still_heard() {
    let (a, b) = (conn(), conn());
    let id = a.open().unwrap();
    carry(&a, &b).unwrap();
    assert!(sends(&b, id, b"answer"));
    b.finish(id);
    // The asker has not finished: it is told that nobody listens any more.
    b.close(id, false);
    assert_eq!(carry(&b, &a).unwrap().last(), Some(&(Kind::Reset, id, 0)));
    assert!(matches!(a.is_gone(id), Look::Is(())));
    assert_eq!(a.send(id, b"x", &mut 0).err(), Some(Gone::Lost));
    assert_eq!(is(a.recv(id, 10)), Some(Some(Bytes::from("answer"))));
    assert_eq!(is(a.recv(id, 10)), Some(None));
}

#[test]
fn who_leaves_before_its_last_word_is_not() {
    let (a, b) = (conn(), conn());
    let id = a.open().unwrap();
    assert!(sends(&a, id, b"half"));
    a.close(id, false);
    carry(&a, &b).unwrap();
    assert_eq!(b.recv(id, 10).err(), Some(Gone::Lost));
    assert_eq!(b.lock().held.inbox(), 0);
    // What was on its way to the one that left is dropped.
    assert_eq!(give(&a, Kind::Data, id, b"late"), Ok(Event::None));
    b.close(id, false);
    assert!(carry(&b, &a).unwrap().is_empty());
}

/// Whether the driver would write now.
fn writes(c: &Conn) -> bool {
    let told = std::pin::pin!(c.write.notified());
    told.poll(&mut Context::from_waker(Waker::noop()))
        .is_ready()
}

#[test]
fn what_nobody_waits_for_goes_with_the_next_frame_or_a_push() {
    let late = Arc::new(AtomicBool::new(false));
    let c = Conn::new(
        BOUNDS,
        Peer::OpensChannels,
        Arc::default(),
        Arc::clone(&late),
    );
    c.push();
    assert!(!writes(&c), "nothing waits");
    let id = c.open().unwrap();
    assert!(!writes(&c) && late.swap(false, Ordering::Relaxed));
    assert!(sends(&c, id, b"said") && writes(&c) && !late.load(Ordering::Relaxed));
    c.take_out(Vec::new());
    assert!(c.message(b"later", true));
    c.close(id, true);
    assert!(!writes(&c) && late.load(Ordering::Relaxed));
    c.push();
    assert!(writes(&c));
    assert!(c.message(b"now", false));
    assert!(writes(&c));
    assert_eq!(c.take_out(Vec::new()).len(), 3 * HEAD + 8);
}

#[test]
fn a_message_without_its_end_is_not_one() {
    let c = conn();
    give(&c, Kind::Open, 1, b"").unwrap();
    give(&c, Kind::DataPart, 1, b"some").unwrap();
    assert!(is(c.recv(1, 10)).is_none());
    give(&c, Kind::End, 1, b"").unwrap();
    assert_eq!(c.recv(1, 10).err(), Some(Gone::Lost));
}

#[test]
fn a_large_message_goes_as_fast_as_it_is_taken() {
    let (a, b) = (conn(), conn());
    let id = a.open().unwrap();
    let msg: Vec<u8> = (0..700_001u32).map(|i| (i % 251) as u8).collect();
    let (mut sent, mut got, mut turns) = (0, None, 0);
    let mut most = 0;
    while got.is_none() {
        let _ = a.send(id, &msg, &mut sent);
        carry(&a, &b).unwrap();
        most = most.max(b.lock().held.inbox());
        got = is(b.recv(id, msg.len()));
        carry(&b, &a).unwrap();
        turns += 1;
    }
    assert!(got.flatten().unwrap() == msg[..]);
    assert!(most <= WINDOW, "{most}");
    assert!((3..6).contains(&turns), "{turns}");
    // All it was given it may send again.
    let c = |c: &Conn| {
        let g = c.lock();
        (
            g.channels[&id].credit,
            g.channels[&id].window,
            g.channels[&id].owed,
        )
    };
    let (credit, _, _) = c(&a);
    let (_, window, owed) = c(&b);
    assert_eq!(credit, window);
    assert_eq!(window + owed, WINDOW);
}

#[test]
fn no_crumbs_are_sent_of_a_large_message() {
    let (a, b) = (conn(), conn());
    let id = a.open().unwrap();
    let mut sent = 0;
    assert!(is(a.send(id, &vec![1; WINDOW], &mut sent)).is_none());
    let kinds = carry(&a, &b).unwrap();
    assert!(
        kinds[1..].iter().all(|k| k.2 >= MAX_PAYLOAD / 4),
        "{kinds:?}"
    );
    assert!(is(a.send(id, &vec![1; WINDOW], &mut sent)).is_none());
    assert!(a.take_out(Vec::new()).is_empty());
}

/// Uses up `id`'s credit but for `left` bytes.
fn spend(c: &Conn, id: u32, left: usize) {
    c.lock().channels.get_mut(&id).unwrap().credit = left;
    c.take_out(Vec::new());
}

fn written(c: &Conn) -> Vec<(Kind, usize)> {
    let out = c.take_out(Vec::new());
    let (mut rest, mut all) = (&out[..], vec![]);
    while let Some(h) = Head::read(rest).unwrap() {
        all.push((h.kind, h.len));
        rest = &rest[HEAD + h.len..];
    }
    all
}

#[test]
fn credit_is_kept_to_the_byte() {
    let c = conn();
    let id = c.open().unwrap();
    spend(&c, id, HEAD - 1);
    assert!(!sends(&c, id, b""));
    spend(&c, id, HEAD);
    assert!(!sends(&c, id, b"x"));
    assert!(sends(&c, id, b""));
    assert_eq!(written(&c), [(Kind::Data, 0)]);
    spend(&c, id, HEAD + 5);
    assert!(!sends(&c, id, b"123456"));
    assert!(sends(&c, id, b"12345"));
    assert_eq!(c.lock().channels[&id].credit, 0);

    let (least, large) = (MAX_PAYLOAD / 4, vec![0; MAX_PAYLOAD]);
    let mut sent = 0;
    spend(&c, id, HEAD + least - 1);
    assert!(is(c.send(id, &large, &mut sent)).is_none());
    assert_eq!((sent, written(&c)), (0, vec![]));
    spend(&c, id, HEAD + least);
    assert!(is(c.send(id, &large, &mut sent)).is_none());
    assert_eq!((sent, written(&c)), (least, vec![(Kind::DataPart, least)]));
}

#[test]
fn credit_comes_back_by_halves_while_there_is_more_to_come() {
    let c = conn();
    give(&c, Kind::Open, 1, b"").unwrap();
    let full = vec![0; MAX_PAYLOAD - HEAD];
    for _ in 0..4 {
        give(&c, Kind::Data, 1, &full).unwrap();
    }
    assert_eq!(WINDOW, 4 * MAX_PAYLOAD);
    is(c.recv(1, MAX_PAYLOAD)).unwrap();
    assert_eq!(written(&c), []);
    is(c.recv(1, MAX_PAYLOAD)).unwrap();
    assert_eq!(written(&c), [(Kind::Credit, 4)]);
    assert_eq!(c.lock().channels[&1].window, WINDOW / 2);
    give(&c, Kind::End, 1, b"").unwrap();
    is(c.recv(1, MAX_PAYLOAD)).unwrap();
    is(c.recv(1, MAX_PAYLOAD)).unwrap();
    assert_eq!(written(&c), []);
}

#[test]
fn a_message_over_what_the_taker_allows_ends_it() {
    let c = conn();
    give(&c, Kind::Open, 1, b"").unwrap();
    give(&c, Kind::Data, 1, b"12345").unwrap();
    give(&c, Kind::DataPart, 1, b"123").unwrap();
    give(&c, Kind::Data, 1, b"456").unwrap();
    assert_eq!(is(c.recv(1, 5)), Some(Some(Bytes::from("12345"))));
    give(&c, Kind::Data, 1, b"789").unwrap();
    give(&c, Kind::End, 1, b"").unwrap();
    assert_eq!(c.recv(1, 5).err(), Some(Gone::TooLong));
    // Nothing of the rest passes for a message or for a clean end.
    assert_eq!(c.recv(1, 5).err(), Some(Gone::Lost));
    assert_eq!(written(&c), [(Kind::Reset, 0)]);
    assert_eq!(c.lock().held.inbox(), 0);
}

#[test]
fn a_peer_that_breaks_the_rules_is_found_out() {
    let unexpected = |k: Kind| Err(Malformed::Unexpected(k as u8));
    let c = conn();
    for kind in [Kind::Greeting, Kind::Refused] {
        assert_eq!(give(&c, kind, 0, b""), unexpected(kind));
    }
    assert_eq!(give(&c, Kind::Alive, 0, b"x"), unexpected(Kind::Alive));
    assert_eq!(give(&c, Kind::Alive, 0, b""), Ok(Event::None));
    assert_eq!(give(&c, Kind::Open, 1, b"x"), unexpected(Kind::Open));
    assert_eq!(give(&c, Kind::Open, 1, b""), Ok(Event::Opened(1)));
    assert_eq!(give(&c, Kind::Open, 1, b""), unexpected(Kind::Open));
    for kind in [Kind::End, Kind::Reset] {
        assert_eq!(give(&c, kind, 1, b"x"), unexpected(kind));
    }
    for n in [0, 3, 5] {
        assert_eq!(
            give(&c, Kind::Credit, 1, &vec![0; n]),
            unexpected(Kind::Credit)
        );
    }
    give(&c, Kind::End, 1, b"").unwrap();
    assert_eq!(give(&c, Kind::Data, 1, b""), unexpected(Kind::Data));

    give(&c, Kind::Open, 2, b"").unwrap();
    let full = vec![0; MAX_PAYLOAD - HEAD];
    for _ in 0..WINDOW / MAX_PAYLOAD {
        give(&c, Kind::Data, 2, &full).unwrap();
    }
    assert_eq!(give(&c, Kind::Data, 2, b""), Err(Malformed::OverCredit));
}

#[test]
fn messages_come_whole_and_within_their_limit() {
    let (a, b) = (conn(), hearer());
    let msg = vec![7; 150_000];
    assert!(a.message(&msg, false));
    let out = a.take_out(Vec::new());
    let (mut rest, mut got) = (&out[..], vec![]);
    while let Some(h) = Head::read(rest).unwrap() {
        let (payload, tail) = rest[HEAD..].split_at(h.len);
        got.push(give(&b, h.kind, 0, payload).unwrap());
        rest = tail;
    }
    assert_eq!(got, [Event::None, Event::None, Event::Message(msg.into())]);

    // Written.
    a.take_out(Vec::new());
    assert!(!a.message(&vec![0; BOUNDS.message + 1], false));
    assert!(a.message(&vec![0; BOUNDS.message], false));
    for _ in 0..3 {
        give(&b, Kind::MessagePart, 0, &[0; MAX_PAYLOAD]).unwrap();
    }
    let rest = BOUNDS.message - 3 * MAX_PAYLOAD;
    give(&b, Kind::MessagePart, 0, &vec![0; rest]).unwrap();
    assert_eq!(give(&b, Kind::Message, 0, b"x"), Err(Malformed::TooLong));
}

#[test]
fn a_number_in_use_is_not_given_again() {
    let a = conn();
    a.lock().last = u32::MAX - 1;
    let first = a.open().unwrap();
    a.lock().last = u32::MAX - 1;
    assert_eq!((first, a.open()), (u32::MAX, Some(0)));
}

#[test]
fn a_lost_connection_gives_what_came_and_nothing_more() {
    let c = conn();
    give(&c, Kind::Open, 1, b"").unwrap();
    give(&c, Kind::Data, 1, b"last").unwrap();
    c.lose();
    assert_eq!(is(c.recv(1, 10)), Some(Some(Bytes::from("last"))));
    assert_eq!(c.recv(1, 10).err(), Some(Gone::Lost));
    assert_eq!(c.send(1, b"", &mut 0).err(), Some(Gone::Lost));
    assert!(matches!(c.is_gone(1), Look::Is(())));
    assert!(!c.message(b"", false));
    assert_eq!(c.open(), None);
    c.finish(1);
    c.close(1, false);
    assert!(c.take_out(Vec::new()).is_empty());
}

#[test]
fn each_connection_takes_only_what_it_is_for() {
    for (peer, kind) in [
        (Peer::Answers, Kind::Open),
        (Peer::Answers, Kind::Message),
        (Peer::Answers, Kind::MessagePart),
        (Peer::SendsMessages, Kind::Open),
        (Peer::OpensChannels, Kind::Message),
    ] {
        let c = Conn::new(BOUNDS, peer, Arc::default(), Arc::default());
        let r = give(&c, kind, 0, b"");
        assert_eq!(r, Err(Malformed::Unexpected(kind as u8)), "{peer:?}");
    }
}

#[test]
fn a_channel_both_finished_is_gone() {
    let (a, b) = (conn(), conn());
    let id = a.open().unwrap();
    a.finish(id);
    carry(&a, &b).unwrap();
    assert!(matches!(a.is_gone(id), Look::Wait(_)));
    assert!(matches!(b.is_gone(id), Look::Wait(_)));
    b.finish(id);
    carry(&b, &a).unwrap();
    assert!(matches!(a.is_gone(id), Look::Is(())));
    assert!(matches!(b.is_gone(id), Look::Is(())));
}

#[test]
fn what_nobody_took_is_let_go_of_with_the_channel() {
    let c = conn();
    give(&c, Kind::Open, 1, b"").unwrap();
    give(&c, Kind::Data, 1, b"unread").unwrap();
    assert!(c.lock().held.inbox() > 0);
    c.close(1, false);
    assert_eq!(c.lock().held.inbox(), 0);
}

#[test]
fn every_breach_has_words() {
    use Malformed::*;
    let all = [
        Kind(9),
        Length(9),
        Unexpected(9),
        TooLong,
        TooMany,
        OverCredit,
    ];
    assert!(all.iter().all(|m| m.to_string().len() > 10));
}
