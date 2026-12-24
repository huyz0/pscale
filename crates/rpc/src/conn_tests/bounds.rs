//! What a peer can make the other side hold.

use proptest::prelude::*;

use super::*;

#[test]
fn messages_behind_a_full_queue_are_dropped() {
    let a = conn();
    assert!(a.message(&[0; 5000], false), "one alone always goes");
    assert!(!a.message(b"", false));
    a.take_out(Vec::new());
    assert!(!a.message(b"", false), "it is being written");
    a.take_out(Vec::new());
    assert!(a.message(&[0; 500 - HEAD], false));
    assert!(!a.message(&[0; 501], false));
    assert!(a.message(&[0; 500], false));
}

#[test]
fn only_so_many_channels() {
    let (a, b) = (conn(), conn());
    let ids: Vec<_> = (0..3).map(|_| a.open().unwrap()).collect();
    assert_eq!(a.open(), None);
    carry(&a, &b).unwrap();
    // Counted by who takes them too.
    assert_eq!(give(&b, Kind::Open, 99, b""), Ok(Event::None));
    assert_eq!(carry(&b, &a).unwrap(), [(Kind::Reset, 99, 0)]);
    a.close(ids[1], false);
    assert!(a.open().is_some());
}

#[test]
fn the_channel_that_brings_too_much_for_all_is_ended_alone() {
    let c = conn();
    let full = vec![0; MAX_PAYLOAD - HEAD];
    for id in 1..=2 {
        give(&c, Kind::Open, id, b"").unwrap();
        for _ in 0..2 {
            give(&c, Kind::Data, id, &full).unwrap();
        }
    }
    let left = BOUNDS.inbox - 4 * MAX_PAYLOAD;
    give(&c, Kind::Data, 2, &vec![0; left - HEAD]).unwrap();
    assert_eq!(c.lock().held.inbox(), BOUNDS.inbox);
    assert!(c.take_out(Vec::new()).is_empty());
    give(&c, Kind::Data, 2, b"").unwrap();
    // Its end, already on its way, does not make what was dropped whole.
    give(&c, Kind::End, 2, b"").unwrap();
    give(&c, Kind::Data, 2, b"").unwrap();
    assert_eq!(c.recv(2, MAX_PAYLOAD).err(), Some(Gone::Lost));
    assert_eq!(c.lock().held.inbox(), 2 * MAX_PAYLOAD);
    assert!(is(c.recv(1, MAX_PAYLOAD)).is_some());
    let out = c.take_out(Vec::new());
    let told = Head::read(&out).unwrap().unwrap();
    assert_eq!(told, frame(Kind::Reset, 2, 0));
}

#[test]
fn channels_wait_while_too_much_is_to_be_written() {
    let bounds = Bounds {
        queue: 3 * OUT,
        message: 2 * OUT,
        ..BOUNDS
    };
    let a = Conn::new(bounds, Peer::Answers, Arc::default(), Arc::default());
    let id = a.open().unwrap();
    assert!(a.message(&vec![0; OUT], false));
    assert!(!sends(&a, id, b"x"));
    assert!(a.open().is_some());
    assert!(a.message(&vec![0; OUT], false));
    assert_eq!(a.open(), None);
    a.take_out(Vec::new());
    assert!(sends(&a, id, b"x"));
    assert!(a.open().is_some());
}

#[test]
fn a_peer_s_connections_share_its_bounds() {
    let held = Arc::<Together>::default();
    let conn = || {
        Conn::new(
            BOUNDS,
            Peer::OpensChannels,
            Arc::clone(&held),
            Arc::default(),
        )
    };
    let (a, b) = (conn(), conn());
    let refused = |c: &Conn| Head::read(&c.take_out(Vec::new())).unwrap().is_some();
    for (c, id, no) in [
        (&a, 1, false),
        (&a, 2, false),
        (&b, 1, false),
        (&b, 2, true),
    ] {
        give(c, Kind::Open, id, b"").unwrap();
        assert_eq!(refused(c), no);
    }
    // Four of the largest frames are within the bound, and five are not.
    let frame = vec![0; MAX_PAYLOAD];
    for (c, id, no) in [
        (&a, 1, false),
        (&a, 2, false),
        (&b, 1, false),
        (&a, 1, false),
        (&b, 1, true),
    ] {
        give(c, Kind::Data, id, &frame).unwrap();
        assert_eq!(refused(c), no);
    }
}

#[test]
fn a_peer_that_asks_on_and_on_and_reads_no_answer_is_given_up() {
    let c = conn();
    let end = (0..CONTROL as u32).find_map(|id| give(&c, Kind::Open, id, b"").err());
    assert_eq!(end, Some(Malformed::TooMany));
    // The same for one that lets go of each at once.
    let c = conn();
    let end = (0..CONTROL as u32).find_map(|id| {
        let r = give(&c, Kind::Open, id, b"").and_then(|_| give(&c, Kind::End, id, b""));
        c.finish(id);
        c.close(id, false);
        r.err()
    });
    assert_eq!(end, Some(Malformed::TooMany));
    assert!(c.lock().out.len() < CONTROL + HEAD);
}

proptest! {
    /// Whatever a peer sends, the connection keeps its bounds.
    #[test]
    fn random_frames_stay_within_the_bounds(
        frames in prop::collection::vec((1u8..12, 0u32..5, 0usize..MAX_PAYLOAD, any::<bool>()), 0..200),
        hears: bool,
    ) {
        let c = Conn::new(BOUNDS, if hears { Peer::SendsMessages } else { Peer::OpensChannels }, Arc::default(), Arc::default());
        for (kind, id, len, take) in frames {
            let empty = [Kind::Open as u8, Kind::End as u8, Kind::Reset as u8];
            let len = match kind {
                k if empty.contains(&k) => 0,
                k if k == Kind::Credit as u8 => 4,
                _ => len,
            };
            let head = [&(len as u32).to_be_bytes()[..], &[kind], &id.to_be_bytes()].concat();
            let h = Head::read(&head).unwrap().unwrap();
            if c.receive(h, vec![0; len].into()).is_err() {
                break;
            }
            if take {
                let _ = c.recv(id, 100_000);
            }
            let g = c.lock();
            prop_assert!(g.channels.len() <= BOUNDS.channels);
            prop_assert!(g.partial.len() <= BOUNDS.message);
            let held = |c: &Chan| c.inbox.iter().map(|(p, _)| HEAD + p.len()).sum::<usize>();
            prop_assert_eq!(g.held.inbox(), g.channels.values().map(held).sum::<usize>());
            prop_assert!(g.held.inbox() <= BOUNDS.inbox);
            prop_assert!(g.channels.values().all(|c| c.partial.len() <= 100_000));
        }
    }
}
