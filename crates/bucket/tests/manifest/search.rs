//! What the manifest says of search indexes (AC-52).

use super::*;

fn indexed() -> Manifest {
    Manifest {
        search: Some(Search {
            set: Bytes::from_static(b"what the indexes are"),
            packs: vec![3 << 90, 4 << 90],
            retired: vec![Retired { id: 1 << 91, at: 5 }],
        }),
        ..full()
    }
}

/// AC-52: a bucket that never had a search index has the manifest it had before there were any,
/// written out here by hand.
#[test]
fn a_manifest_without_search_indexes_keeps_its_bytes() {
    let m = Manifest {
        owner_group: 4,
        folded_through: 5,
        freeze_index: 6,
        gc_horizon: 7,
        next_l0: 8,
        retired: vec![Retired { id: 9, at: 10 }],
        folds: vec![fold(8)],
        ..Manifest::default()
    };
    let mut want = b"PSCM\x01".to_vec();
    let nonce = 101;
    for v in [BUCKET, 8, nonce, ME.epoch, ME.term, 1, 4, 5, 6, 7, 8] {
        want.extend(v.to_be_bytes());
    }
    want.extend(1u32.to_be_bytes());
    want.extend(9u128.to_be_bytes());
    want.extend(10u64.to_be_bytes());
    want.extend(1u32.to_be_bytes());
    want.extend(8u64.to_be_bytes());
    want.extend((8u128 << 80).to_be_bytes());
    want.extend([8; 32]);
    want.extend(m.set.encode().unwrap());
    let tag = mac().sign(&want);
    want.extend(tag);
    assert_eq!(seeded(ME, m).2, want);
}

#[test]
fn search_indexes_read_back_and_damage_to_them_is_refused() {
    let (store, _, bytes) = seeded(ME, indexed());
    let back = block_on(client(&store, 2).load(ME)).unwrap().unwrap();
    assert_eq!(back.manifest.search, indexed().search);
    assert_eq!(back.manifest.set, full().set);
    let mut empty = full();
    empty.search = Some(Search::default());
    let (store, ..) = seeded(ME, empty);
    let back = block_on(client(&store, 2).load(ME)).unwrap().unwrap();
    assert_eq!(back.manifest.search, Some(Search::default()));
    let refused = |b: Vec<u8>| {
        store.with(|s| s.now = Some((b.into(), 1)));
        let e = block_on(client(&store, 1).load(ME)).unwrap_err();
        matches!(e, ManifestError::Integrity | ManifestError::Set(_))
    };
    for i in 0..bytes.len() {
        let mut bad = bytes.to_vec();
        bad[i] ^= 0x10;
        assert!(refused(bad), "byte {i}");
        assert!(refused(bytes[..i].to_vec()), "cut at {i}");
        // Cut, and with a tag that fits.
        let mut cut = bytes[..i.min(bytes.len() - 33)].to_vec();
        cut.extend(mac().sign(&cut));
        assert!(refused(cut), "signed, cut at {i}");
    }
}

/// As for files; the ids of packs are no SSTs'.
#[test]
fn an_edit_never_names_a_retired_pack() {
    let (store, l, _) = seeded(ME, indexed());
    let mut c = client(&store, 1);
    for (id, at_once) in [(3 << 90, true), (1 << 91, false)] {
        let mut next = indexed();
        let s = next.search.as_mut().unwrap();
        if at_once {
            s.retired.push(Retired { id, at: 1 });
        } else {
            s.packs.push(id);
            s.retired.clear();
        }
        let e = block_on(c.write(Some(&l), next, ME)).unwrap_err();
        assert!(matches!(e, ManifestError::Retired(i) if i == id));
    }
    let mut next = indexed();
    next.search.as_mut().unwrap().packs[0] = next.retired[0].id;
    committed(block_on(c.write(Some(&l), next, ME)));
}
