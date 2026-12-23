use super::*;
use proptest::prelude::*;

fn frame(tag: u8, body: usize) -> Vec<u8> {
    let len = (body as u32 + 4).to_be_bytes();
    [&[tag][..], &len, &vec![b'S'; body]].concat()
}

fn error() -> PgError {
    PgError::error(*b"08007", "lost")
}

/// The tags of the answers to what is owed, and how it stands then.
fn lose(t: &mut Track, status: TxStatus) -> (String, Lost) {
    let mut out = Out::default();
    let lost = t.lose(&mut out, &error(), status);
    let (mut b, mut tags) = (out.bytes(), String::new());
    while !b.is_empty() {
        tags.push(b[0].into());
        let len = u32::from_be_bytes([b[1], b[2], b[3], b[4]]) as usize;
        if b[0] == b'Z' {
            assert_eq!(b[5], status as u8);
        }
        b = &b[1 + len..];
    }
    (tags, lost)
}

fn sent(tags: &str) -> Track {
    let mut t = Track::default();
    for tag in tags.bytes() {
        t.sent(&frame(tag, 3));
    }
    t
}

#[test]
fn everything_without_an_answer_gets_one() {
    for (tags, answers, skip) in [
        ("", "", false),
        ("Q", "EZ", false),
        ("QQ", "EZEZ", false),
        ("F", "EZ", false),
        ("PBDES", "EZ", false),
        // The rest of the batch is still to come.
        ("PBDE", "E", true),
        ("PBESPBESQ", "EZEZEZ", false),
        ("S", "Z", false),
        // Nothing answers these.
        ("HXdcf", "", false),
        // Skipped with the batch it is in.
        ("PQS", "EZ", false),
    ] {
        let mut t = sent(tags);
        let under_way = !answers.is_empty();
        assert_eq!(t.is_settled(), !under_way, "{tags}");
        let (got, lost) = lose(&mut t, TxStatus::Idle);
        assert_eq!(got, answers, "{tags}");
        assert_eq!((lost.under_way, lost.skip), (under_way, skip), "{tags}");
        assert!(t.is_settled());
        assert_eq!(lose(&mut t, TxStatus::Failed).0, "");
    }
}

#[test]
fn what_was_answered_is_not_answered_again() {
    let mut t = sent("PBESQPBE");
    t.answered(1, Some(false));
    assert_eq!(lose(&mut t.clone(), TxStatus::Failed).0, "EZE");
    t.answered(1, Some(false));
    assert_eq!(lose(&mut t.clone(), TxStatus::Idle).0, "E");
    // Its error was told, but not yet the end of its batch.
    t.answered(0, Some(true));
    t.sent(&frame(b'B', 0));
    let (answers, lost) = lose(&mut t.clone(), TxStatus::Idle);
    assert_eq!((answers.as_str(), lost.skip), ("", true));
    t.sent(&frame(b'S', 0));
    let (answers, lost) = lose(&mut t.clone(), TxStatus::Idle);
    assert_eq!((answers.as_str(), lost.skip), ("Z", false));
    // Output in the middle of a statement says nothing of it.
    t.answered(0, None);
    assert_eq!(lose(&mut t, TxStatus::Idle).0, "Z");
    // A session that goes on in the middle of a batch.
    let mut t = Track::resumed(true);
    t.sent(&frame(b'E', 0));
    assert_eq!(lose(&mut t, TxStatus::Idle).0, "");
}

#[test]
fn a_message_sent_in_part_is_answered_and_its_rest_told() {
    let mut t = Track::default();
    let q = frame(b'Q', 100);
    t.sent(&q[..60]);
    let (answers, lost) = lose(&mut t, TxStatus::Idle);
    assert_eq!((answers.as_str(), lost.discard), ("EZ", 45));
    assert!(lost.head.is_empty());
    // Of a header alone nobody knows what it is.
    t.sent(&q[..3]);
    let (answers, lost) = lose(&mut t, TxStatus::Idle);
    assert_eq!((answers.as_str(), lost.discard), ("", 0));
    assert_eq!(lost.head, q[..3]);
}

#[test]
fn a_length_no_message_has_ends_the_reading() {
    let mut t = Track::default();
    t.sent(&[b'Q', 0, 0, 0, 3]);
    t.sent(&frame(b'Q', 0));
    assert_eq!(lose(&mut t, TxStatus::Idle).0, "EZ");
}

proptest! {
    /// However the bytes are cut, they are the same messages.
    #[test]
    fn cuts_change_nothing(
        frames in prop::collection::vec((prop::sample::select(b"QSPBEDCHF".to_vec()), 0..20_usize), 0..30),
        cuts in prop::collection::vec(1..12_usize, 1..20),
    ) {
        let bytes: Vec<u8> = frames.iter().flat_map(|(t, n)| frame(*t, *n)).collect();
        let (mut whole, mut cut) = (Track::default(), Track::default());
        whole.sent(&bytes);
        let mut rest = &bytes[..];
        for n in cuts.iter().cycle() {
            let (now, later) = rest.split_at((*n).min(rest.len()));
            cut.sent(now);
            rest = later;
            if rest.is_empty() {
                break;
            }
        }
        prop_assert_eq!(whole.owed, cut.owed);
        prop_assert_eq!((cut.left, cut.head.len()), (0, 0));
    }
}
