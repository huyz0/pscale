//! An index dropped, or a table's rows stored anew, in a group where a SERIALIZABLE transaction that read
//! it is prepared and not decided yet (decision OQ-91).

mod groups;
mod serials;
mod three;

use std::ops::Bound;

use groups::*;
use pscale_txn::{INDEX_PREFIX, Say};
use serials::*;
use three::*;

/// The database of every key.
const DB: u64 = pscale_txn::SPREAD | 10;

/// An index of a table in `DB`, or its rows if that is 0.
fn index(of: u8) -> Vec<u8> {
    let mut k = DB.to_be_bytes().to_vec();
    k.extend([0, 0, 0, 7, 0, 0, 0, of]);
    assert_eq!(k.len(), INDEX_PREFIX);
    k
}

/// Commits at `level` with writes in both groups, the second one's being that of a drop.
fn drops(s: &mut Groups, level: Isolation, number: u64, of: u8) -> Session {
    let mut d = Session::at(level, number, 2);
    assert_eq!(d.write(s, 0, 9, Some(1)), Ok(Some(())));
    let wrote = d.on(s, 1, |e, id| {
        e.write_derived(id, &index(of), Some(&[])).map(Step::Done)
    });
    assert_eq!(wrote, Ok(Some(())));
    d.wrote.push(1);
    d
}

#[test]
fn a_drop_does_not_pass_who_read_the_index_and_is_prepared() {
    for (level, index_id) in [(RC, 3), (RR, 3), (SER, 3), (RC, 0), (SER, 0)] {
        let mut s = Groups::new(2);
        let mut t = Session::new(1, 2);
        let of = [index(index_id), vec![1, 5]].concat();
        let read = t.on(&mut s, 1, |e, id| {
            let end = [index(index_id), vec![1, 6]].concat();
            let each = |_: &[u8], _: &[u8]| panic!("there are none");
            Ok(
                e.scan(id, Bound::Included(&of), Bound::Excluded(&end), each)?
                    .map(|_| ()),
            )
        });
        assert_eq!(read, Ok(Some(())));
        assert_eq!(t.write(&mut s, 0, 1, Some(1)), Ok(Some(())));
        assert!(t.commit(&mut s));
        // Its outcome is long on its way to the group where it read.
        let quiet = |_: &mut Groups, m: pscale_txn::Message| match m.say {
            Say::Commit(_) => vec![],
            _ => vec![0],
        };
        while t.end(&s).is_none() {
            s.step_with(quiet);
        }
        assert_eq!(t.end(&s), Some(End::Committed));
        let mut d = drops(&mut s, level, 2, index_id);
        while d.end(&s).is_none() {
            d.commit(&mut s);
            s.step_with(quiet);
        }
        let refused = Some(End::Aborted(TxnError::SerializationFailure));
        assert_eq!(d.end(&s), refused, "{level:?}");
        s.steps(200);
        // Once that is decided nobody is in the way.
        let mut d = drops(&mut s, level, 3, index_id);
        s.until(|s| {
            d.commit(s);
            d.end(s).is_some()
        });
        assert_eq!(d.end(&s), Some(End::Committed), "{level:?}");
        s.steps(200);
        s.kept.clear();
        s.check_clean(&[1, 9]);
    }
}
