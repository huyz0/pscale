//! The tree against the standard library's map.

use std::collections::BTreeMap;
use std::ops::Bound::{self, Excluded, Included, Unbounded};

use proptest::prelude::*;

use super::*;

/// Keys that often have much in common, of any length, some the start of others.
fn key() -> impl Strategy<Value = Vec<u8>> {
    let part = prop_oneof![
        Just(&b""[..]),
        Just(&b"tables/1/"[..]),
        Just(&b"tables/2/and more"[..]),
        Just(&b"\0\0\0\0\0\0\0\0\0"[..]),
        Just(&b"\xff\xff\xff\xff\xff\xff\xff\xff"[..]),
    ];
    let end = prop_oneof![
        any::<u16>().prop_map(|n| n.to_be_bytes().to_vec()),
        (0..400u32).prop_map(|n| n.to_be_bytes().to_vec()),
        prop::collection::vec(prop_oneof![Just(0), Just(1), Just(255u8)], 0..12),
    ];
    (part, end).prop_map(|(a, b)| [a, &b].concat())
}

#[derive(Clone, Debug)]
enum Add {
    Any(Vec<u8>),
    /// So many keys in order behind a start.
    Run(Vec<u8>, u16, bool),
    /// So many, each put in behind the one before while it goes there.
    Fill(Vec<u8>, u16),
}

fn adds() -> impl Strategy<Value = Vec<Add>> {
    let run = (key(), 1..300u16, any::<bool>()).prop_map(|(k, n, down)| Add::Run(k, n, down));
    let fill = (key(), 1..300u16).prop_map(|(k, n)| Add::Fill(k, n));
    prop::collection::vec(
        prop_oneof![20 => key().prop_map(Add::Any), 1 => run, 1 => fill],
        0..600,
    )
}

fn put(tree: &mut Tree<u32>, map: &mut BTreeMap<Vec<u8>, u32>, key: Vec<u8>) {
    let n = map.len() as u32;
    match tree.find(&key) {
        Ok(p) => {
            let (k, v) = tree.at_mut(p).unwrap();
            assert_eq!(k, key);
            assert_eq!(map.insert(key, n), Some(std::mem::replace(v, n)));
        }
        Err(p) => {
            tree.insert(p, Box::from(&*key), n);
            assert_eq!(map.insert(key, n), None);
        }
    }
    assert_eq!(tree.len(), map.len());
}

fn fill(tree: &mut Tree<u32>, map: &mut BTreeMap<Vec<u8>, u32>, start: &[u8], n: u16) {
    let mut last: Option<(Place, End)> = None;
    for i in 0..n {
        let key = [start, &i.to_be_bytes()].concat();
        let found = tree.find(&key);
        if let Some((place, end)) = &mut last {
            let goes_on = tree.goes_on(*place, &key, end);
            assert_eq!(goes_on, found == Err(*place), "{key:?}");
        }
        let Err(place) = found else {
            last = None;
            continue;
        };
        let behind = tree.insert(place, Box::from(&*key), map.len() as u32);
        map.insert(key, map.len() as u32);
        last = match (behind, last) {
            (Some(p), Some((before, end))) if before == place => Some((p, end)),
            (p, _) => p.map(|p| (p, End::Unknown)),
        };
    }
}

fn all<'a>(tree: &'a Tree<u32>, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Vec<(&'a [u8], u32)> {
    tree.range(start, end).map(|(k, v)| (&**k, *v)).collect()
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn it_answers_as_the_standard_map(
        adds in adds(),
        looks in prop::collection::vec(key(), 1..80),
        ranges in prop::collection::vec((key(), key(), 0..3u8, 0..3u8, 0..90usize), 1..20),
    ) {
        let (mut tree, mut map) = (Tree::default(), BTreeMap::new());
        for add in adds {
            match add {
                Add::Any(key) => put(&mut tree, &mut map, key),
                Add::Run(start, n, down) => for i in 0..n {
                    let i = if down { n - i } else { i };
                    put(&mut tree, &mut map, [&start[..], &i.to_be_bytes()].concat());
                },
                Add::Fill(start, n) => fill(&mut tree, &mut map, &start, n),
            }
        }
        let known: Vec<_> = map.keys().cloned().collect();
        for key in looks.iter().chain(&known) {
            prop_assert_eq!(tree.get(key), map.get(key));
        }
        let keys: Vec<&[u8]> = looks.iter().map(|k| &**k).collect();
        let mut found = vec![None; keys.len()];
        tree.get_many(&keys, &mut found, |_| {});
        let want: Vec<_> = looks.iter().map(|k| map.get(k)).collect();
        prop_assert_eq!(found, want);
        for (a, b, from, to, n) in &ranges {
            let (a, b) = (a.min(b), a.max(b));
            let bound = |k, how| [Included(k), Excluded(k), Unbounded][usize::from(how)];
            let (start, end) = (bound(&**a, *from), bound(&**b, *to));
            if a == b && start != Included(a) && end != Included(b) {
                continue;
            }
            let want: Vec<_> = map.range::<[u8], _>((start, end)).map(|(k, v)| (&**k, *v)).collect();
            prop_assert_eq!(&all(&tree, start, end), &want);
            let last = want.iter().nth_back(n.saturating_sub(1)).map(|(k, _)| *k);
            prop_assert_eq!(tree.nth_back(start, end, *n), last);
        }
        // Step by step, as a commit of neighbours goes.
        let mut place = map.first_key_value().map(|(k, _)| tree.find(k).unwrap());
        for (key, value) in &map {
            let (k, v) = tree.at_mut(place.unwrap()).unwrap();
            prop_assert_eq!((k, &*v), (&**key, value));
            place = Some(tree.after(place.unwrap()));
        }
        prop_assert!(place.is_none_or(|p| tree.at_mut(p).is_none()));
    }
}

/// Places from the end back, and the first one from a key on, over many leaves.
#[test]
fn places_go_back_and_start_at_a_key() {
    let mut tree = Tree::default();
    assert_eq!(tree.before(tree.end()), None);
    assert_eq!(tree.at(tree.end()), None);
    let key = |i: u32| (2 * i + 1).to_be_bytes();
    const MANY: u32 = (3 * RUN * LEAF) as u32;
    for i in (0..MANY).map(|i| i * 7_919 % MANY) {
        let place = tree.find(&key(i)).unwrap_err();
        tree.insert(place, Box::from(&key(i)[..]), i);
    }
    let mut place = tree.end();
    assert_eq!((tree.at(place), tree.place_from(&[255])), (None, place));
    for i in (0..MANY).rev() {
        place = tree.before(place).unwrap();
        assert_eq!(tree.at(place), Some(&i));
        assert_eq!(tree.place_from(&key(i)), place);
        assert_eq!(tree.place_from(&(2 * i).to_be_bytes()), place);
    }
    assert_eq!(tree.before(place), None);
}
