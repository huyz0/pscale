//! What the messages of a part carry, and which operations it takes: those of its own database,
//! and commits that name each group once.

use super::two::BOTH;
use super::*;
use bytes::Bytes;
use pscale_txn::{RowOp, RowOps, SPREAD};

const DB: u64 = SPREAD | 9;

fn scan<'a>(start: Bound<&'a [u8]>, end: Bound<&'a [u8]>, after: Option<&'a [u8]>) -> Op<'a> {
    Op::Scan(ScanOf {
        scan: 1,
        view: None,
        start,
        end,
        after,
    })
}

fn is_of(op: &Op<'_>) -> bool {
    // As it comes to the other node.
    let sent = Message::Ask(1, Point::default(), Op::Holds).encode();
    let mut bytes = sent[..sent.len() - 1].to_vec();
    op.put(&mut bytes);
    match Message::decode(&bytes) {
        Some(Message::Ask(_, _, op)) => op.is_of((DB, 2)),
        m => panic!("{m:?}"),
    }
}

#[test]
fn an_operation_is_of_its_part_s_database() {
    let (ours, theirs) = (DB.to_be_bytes(), (DB + 1).to_be_bytes());
    let now = Point::default();
    let of = |a: &[u8], b: &[u8]| {
        let mode = LockMode::Update;
        let few = |start: &[u8], end: Option<&[u8]>| {
            let (start, end) = (start.to_vec(), end.map(<[u8]>::to_vec));
            Op::Few(now, vec![KeyRange { start, end }].into())
        };
        let (i, e) = (Bound::Included(&ours[..]), Bound::Excluded(&ours[..]));
        let mut all = vec![
            is_of(&Op::Read(now, a)),
            is_of(&Op::Reads(now, vec![b, a].into())),
            is_of(&few(b, Some(a))) && is_of(&few(a, Some(b))),
            is_of(&Op::Latest(a)),
            is_of(&Op::Wrote(a)),
            is_of(&Op::LockObject(a, mode)),
            is_of(&Op::LockAside(a, mode)),
            is_of(&Op::TryLock(a, mode)),
            is_of(&Op::LockNewest(a, mode, None)),
            is_of(&Op::LockNewest(
                &ours,
                mode,
                Some(Sought {
                    key: a,
                    view: now,
                    lock: Some(mode),
                }),
            )),
            is_of(&Op::LockCurrent(now, a, mode)),
            is_of(&Op::Refer(now, a, Some(7))),
            is_of(&Op::Insert(a, b"v")),
            is_of(&Op::Write(a, None)),
            is_of(&Op::Moved(a, b)),
            is_of(&Op::Moved(b, a)),
            is_of(&Op::Moved(a, b"")),
            is_of(&scan(Bound::Included(a), e, None)),
            is_of(&scan(i, Bound::Excluded(a), None)),
            is_of(&scan(i, e, Some(a))),
            is_of(&Op::Tail(Bound::Included(a), e, 1))
                && is_of(&Op::Tail(i, Bound::Excluded(a), 1)),
            is_of(&Op::Weigh(Bound::Included(a), e)) && is_of(&Op::Weigh(i, Bound::Excluded(a))),
            is_of(&Op::Size(Bound::Included(a), e)) && is_of(&Op::Size(i, Bound::Excluded(a))),
        ];
        for op in [
            RowOp::Lock(a, mode),
            RowOp::Insert(a, b"v"),
            RowOp::Fresh(a, b"v"),
            RowOp::Delete(a),
            RowOp::Moved(b, a),
            RowOp::Moved(a, b""),
            RowOp::Refer(a, Some(7)),
            RowOp::There(a),
            RowOp::Take(a, b"v"),
        ] {
            let mut ops = RowOps::default();
            ops.push(RowOp::Put(b, b"v"));
            ops.push(op);
            all.push(is_of(&Op::Rows(now, Rows::Of(&ops, 0..2))));
        }
        let mut locks = RowOps::default();
        [b, a].iter().for_each(|k| locks.push(RowOp::Lock(k, mode)));
        let locks = Rows::Of(&locks, 0..2);
        all.push(is_of(&Op::LockRows(now, locks, IfHeld::Skip, 1)));
        all
    };
    assert!(of(&ours, &ours).iter().all(|of| *of));
    assert!(!of(&theirs, &ours).iter().any(|of| *of));
    assert!(!is_of(&scan(Bound::Unbounded, Bound::Unbounded, None)));
    assert!(is_of(&Op::Holds) && is_of(&Op::Late));
    let mut put = RowOps::default();
    put.push(RowOp::Put(&ours, b"v"));
    let put = Rows::Of(&put, 0..1);
    assert!(!is_of(&Op::LockRows(now, put, IfHeld::Skip, 1)), "no lock");
    let many = |n| is_of(&Op::Reads(now, vec![&ours[..]; n].into()));
    assert!(many(LOOKUPS) && !many(LOOKUPS + 1));
    let few = |n, r: KeyRange| is_of(&Op::Few(now, vec![r; n].into()));
    let range = KeyRange::new(&ours, &ours);
    assert!(few(LOOKUPS, range.clone()) && !few(LOOKUPS + 1, range));
    assert!(!few(
        1,
        KeyRange {
            start: ours.to_vec(),
            end: None
        }
    ));
}

#[test]
fn a_commit_names_other_groups_once_each() {
    let branch = |group| {
        let id = 1;
        let term = 1;
        Branch { group, term, id }
    };
    let commit = |groups: &[u64]| {
        let others: Vec<_> = groups.iter().map(|g| (branch(*g), 1)).collect();
        is_of(&Op::Commit(others.into()))
    };
    assert!(commit(&[]) && commit(&[1, 3]));
    assert!(!commit(&[1, 1]) && !commit(&[1, 2]));
    let most: Vec<u64> = (3..2 + MAX_GROUPS as u64).collect();
    assert!(commit(&most));
    assert!(!commit(&[&most[..], &[1]].concat()));
}

#[test]
fn two_messages_travel_as_one() {
    let (tell, cancel) = (
        Message::Tell(Tell::Fail).encode(),
        Message::Tell(Tell::Cancel(7)).encode(),
    );
    let (first, second) = apart(both(&tell, &cancel).into());
    assert_eq!(
        (&first[..], second.as_deref()),
        (&tell[..], Some(&cancel[..]))
    );
    // One alone, and what says that more is coming than there is.
    assert_eq!(apart(tell.clone().into()), (tell.clone().into(), None));
    let mut short = both(&tell, b"");
    assert_eq!(
        apart(short.clone().into()),
        (tell.into(), Some(Bytes::new()))
    );
    short.pop();
    assert!(Message::decode(&apart(short.into()).0).is_none());
    assert!(Message::decode(&apart(vec![BOTH, 0].into()).0).is_none());
}
