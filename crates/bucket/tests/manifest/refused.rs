//! What the manifest says of files that did not pass their check (AC-838).

use super::*;
use pscale_bucket::manifest::{MAX_REFUSED, Refused, Work};

fn noted() -> Manifest {
    let mut m = full();
    m.refuse(Work::Merge, 6);
    m.refuse(Work::Merge, 6);
    m.refuse(Work::Fold, 1 << 40);
    m
}

/// One that says nothing of it has the bytes it had before there were such notes, as `search.rs` has them.
#[test]
fn notes_read_back_and_damage_to_them_is_refused() {
    for search in [None, Some(Search::default())] {
        let m = Manifest { search, ..noted() };
        let (store, _, bytes) = seeded(ME, m.clone());
        assert_eq!(bytes[4], if m.search.is_some() { 4 } else { 3 });
        let back = block_on(client(&store, 2).load(ME)).unwrap().unwrap();
        assert_eq!(back.manifest.refused, m.refused);
        assert_eq!(
            (&back.manifest.search, &back.manifest.set),
            (&m.search, &m.set)
        );
        let refused = |b: Vec<u8>| {
            store.with(|s| s.now = Some((b.into(), 1)));
            let e = block_on(client(&store, 1).load(ME)).unwrap_err();
            matches!(e, ManifestError::Integrity | ManifestError::Set(_))
        };
        for i in 0..bytes.len() - 32 {
            assert!(refused(bytes[..i].to_vec()), "cut at {i}");
            let mut cut = bytes[..i].to_vec();
            cut.extend(mac().sign(&cut));
            assert!(refused(cut), "signed, cut at {i}");
        }
        // A kind of work there is not, under a tag that fits.
        let at = bytes
            .windows(9)
            .position(|w| w == [2, 0, 0, 0, 0, 0, 0, 0, 6]);
        let mut odd = bytes[..bytes.len() - 32].to_vec();
        odd[at.unwrap()] = 3;
        odd.extend(mac().sign(&odd));
        assert!(refused(odd));
        assert!(!ManifestError::Integrity.to_string().is_empty());
    }
    let mut m = noted();
    m.passed(Work::Merge);
    m.passed(Work::Fold);
    assert_eq!(seeded(ME, m).2, seeded(ME, full()).2);
}

#[test]
fn notes_count_by_node_and_work_and_the_oldest_goes() {
    let mut m = Manifest::default();
    assert_eq!(m.refuse(Work::Fold, 1), 1);
    assert_eq!(m.refuse(Work::Merge, 1), 1);
    assert_eq!(m.refuse(Work::Fold, 1), 2);
    assert_eq!(m.refuse(Work::Fold, 2), 1);
    m.passed(Work::Fold);
    let note = |work, node, times| Refused { work, node, times };
    assert_eq!(m.refused, [note(Work::Merge, 1, 1)]);
    m.refused[0].times = u32::MAX;
    assert_eq!(m.refuse(Work::Merge, 1), u32::MAX);
    for node in 2..=MAX_REFUSED as u64 {
        m.refuse(Work::Merge, node);
    }
    assert_eq!((m.refused.len(), m.refused[0].node), (MAX_REFUSED, 1));
    m.refuse(Work::Fold, 1);
    assert_eq!((m.refused.len(), m.refused[0].node), (MAX_REFUSED, 2));
    let back = seeded(ME, m.clone()).1;
    assert_eq!(back.manifest.refused, m.refused);
}
