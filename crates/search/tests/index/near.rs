//! The rows nearest to a vector, as `pscale_search::vectors` finds them.

use pscale_blob::block_on;
use pscale_search::vectors::{Near, Similarity, change, definition, nearest};
use pscale_search::{Files, IndexSet, Memory, Room, SearchIndex};

use crate::world::{INDEXES, World};

/// An index of the vectors (n, 0) with the keys n for 0 to 999, sealed, of which those in `gone` were
/// deleted.
fn line(gone: std::ops::Range<u32>) -> SearchIndex {
    let w = World::new(3);
    let mut set = IndexSet::new(7, 0);
    let build = set.create(INDEXES[0], b"1", 0, 0).unwrap();
    set.complete(INDEXES[0], build, vec![]).unwrap();
    let cache = &w.instances[0].cache;
    let room = Room::new(cache, INDEXES[0].0, &Memory::new(64 << 20));
    let of = definition(2, Similarity::Euclidean).unwrap();
    let files = Files::from(&room);
    let open = SearchIndex::open(cache, &*w.keys, &files, &of, &set, INDEXES[0]);
    let index = block_on(&w.time, open).unwrap();
    let row = |n: u32| change(&n.to_be_bytes(), Some(vec![n as f32, 0.0]));
    index.apply(1, (0..1000).map(row).collect()).unwrap();
    index.freeze(1).unwrap();
    index.maintain().unwrap();
    let gone = gone.map(|n| change(&n.to_be_bytes(), None));
    index.apply(2, gone.collect()).unwrap();
    index.caught_up();
    index
}

/// The rows that are nearest to (`x`, 0), in their order.
fn near(index: &SearchIndex, x: f32, rows: usize, share: usize) -> Option<Vec<u32>> {
    let near = Near {
        vector: vec![x, 0.0],
        rows,
        depth: rows,
        clusters: 0,
        share,
    };
    let found = nearest(index, 2, &near, || Ok(Vec::new())).unwrap()?;
    let mut found: Vec<_> = found
        .iter()
        .map(|k| u32::from_be_bytes(k[..].try_into().unwrap()))
        .collect();
    found.sort_unstable();
    Some(found)
}

#[test]
fn a_large_share_of_the_rows_is_not_searched() {
    let index = line(0..0);
    let ten = Some((95..105).collect());
    assert_eq!(near(&index, 99.6, 10, 100), ten);
    assert_eq!(near(&index, 99.6, 10, 101), None);
    assert_eq!(near(&index, 99.6, 11, 100), None);
    assert_eq!(near(&index, 0.0, 1000, 1), Some((0..1000).collect()));
    assert_eq!(near(&index, 0.0, 1001, 1), None);
}

/// Also where the clusters about the vector have too few rows, or none any more.
#[test]
fn as_many_rows_as_asked_for_are_found() {
    let index = line(300..800);
    for (rows, wanted) in [
        (10, 290..300),
        (32, 268..300),
        (33, 267..300),
        (100, 200..300),
        (250, 50..300),
    ] {
        let found = near(&index, 400.0, rows, 1);
        assert_eq!(found, Some(wanted.collect()), "{rows} rows");
    }
}
