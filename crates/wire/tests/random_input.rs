//! AC-14: random input never panics the front end, and what it sends back is
//! a sequence of well-formed backend messages. Two streams: raw random bytes
//! from the first packet on, and, after a real login, frames with valid and
//! invalid tags and random bodies, so the ready phase's decoders and recovery
//! see mostly-plausible messages.

use proptest::prelude::*;
use pscale_wire::testkit::{ConstService, CountingRandom, logged_in, now};
use pscale_wire::{CancelFlag, Config, Connection, DEFAULT_MAX_MESSAGE, Flow};

const BACKEND_TAGS: &[u8] = b"RSKZEN123ntDCIsTdcHWGVA";

/// Splits backend output into messages; `None` if any is malformed.
fn well_formed(mut b: &[u8]) -> Option<usize> {
    let mut n = 0;
    while !b.is_empty() {
        if b.len() < 5 || !BACKEND_TAGS.contains(&b[0]) {
            return None;
        }
        let len = u32::from_be_bytes([b[1], b[2], b[3], b[4]]) as usize;
        if len < 4 || b.len() < 1 + len {
            return None;
        }
        b = &b[1 + len..];
        n += 1;
    }
    Some(n)
}

/// Feeds `input` in pieces of the given sizes, processing after each, until
/// the connection closes; returns everything it sent.
fn drive(
    conn: &mut Connection<ConstService>,
    svc: &ConstService,
    input: &[u8],
    cuts: &[usize],
) -> Vec<u8> {
    let mut rng = CountingRandom(9);
    let mut sent = Vec::new();
    let mut at: usize = 0;
    for &cut in cuts.iter().chain(std::iter::once(&usize::MAX)) {
        let end = at.saturating_add(cut.max(1)).min(input.len());
        conn.feed(&input[at..end]);
        at = end;
        match now(conn.process(svc, &mut rng, &mut sent)) {
            Ok(Flow::Continue) => {}
            Ok(_) | Err(_) => break,
        }
        if at == input.len() {
            break;
        }
    }
    sent
}

fn frame() -> impl Strategy<Value = Vec<u8>> {
    let tag = prop_oneof![
        prop::sample::select(b"QPBDECSHXFdcfp".to_vec()),
        any::<u8>(),
    ];
    let body = prop_oneof![
        prop::collection::vec(any::<u8>(), 0..24),
        prop::collection::vec(
            prop::sample::select(vec![0u8, 0, 1, b'S', b'P', b's', b'x']),
            0..24
        ),
    ];
    let len_bias = prop_oneof![8 => Just(None), 1 => any::<u32>().prop_map(Some)];
    (tag, body, len_bias).prop_map(|(tag, body, len)| {
        let mut m = vec![tag];
        m.extend_from_slice(&len.unwrap_or(body.len() as u32 + 4).to_be_bytes());
        m.extend_from_slice(&body);
        m
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(5_000))]

    #[test]
    fn random_bytes_from_the_first_packet(
        input in prop::collection::vec(any::<u8>(), 0..256),
        cuts in prop::collection::vec(1usize..64, 0..8),
    ) {
        let svc = ConstService::default();
        let config = Config { max_message_bytes: DEFAULT_MAX_MESSAGE, pid: 1, key: 2 };
        let mut conn = Connection::new(config, CancelFlag::new());
        let sent = drive(&mut conn, &svc, &input, &cuts);
        // Before startup the only replies are 'N' to SSL/GSS requests, a v2 error, or messages.
        let rest = sent.iter().position(|&b| b != b'N').map_or(&sent[..0], |i| &sent[i..]);
        let v2 = rest.first() == Some(&b'E') && rest.get(1..7) == Some(b"FATAL:");
        prop_assert!(v2 || well_formed(rest).is_some(), "{sent:?}");
    }

    #[test]
    fn random_frames_after_login(
        frames in prop::collection::vec(frame(), 1..24),
        cuts in prop::collection::vec(1usize..64, 0..8),
    ) {
        let svc = ConstService::default();
        let mut conn = logged_in(&svc, &mut CountingRandom(1), "postgres", "secret");
        let input: Vec<u8> = frames.concat();
        let sent = drive(&mut conn, &svc, &input, &cuts);
        prop_assert!(well_formed(&sent).is_some(), "{sent:?}");
    }
}
