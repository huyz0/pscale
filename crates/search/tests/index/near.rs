//! The rows nearest to a vector, as `pscale_search::vectors` finds them.

use pscale_blob::block_on;
use pscale_search::columns::NONE;
use pscale_search::vectors::{Change, Near, Nearest, Similarity, change, definition, nearest};
use pscale_search::{Definition, Files, IndexSet, Memory, Room, SearchIndex};

use crate::world::{INDEXES, World};

/// An index of `rows`, sealed at 1.
pub fn sealed(of: &Definition, rows: Vec<Change>) -> SearchIndex {
    let w = World::new(3);
    let mut set = IndexSet::new(7, 0);
    let build = set.create(INDEXES[0], b"1", 0, 0).unwrap();
    set.complete(INDEXES[0], build, vec![]).unwrap();
    let cache = &w.instances[0].cache;
    let room = Room::new(cache, INDEXES[0].0, &Memory::new(64 << 20));
    let files = Files::from(&room);
    let open = SearchIndex::open(cache, &*w.keys, &files, of, &set, INDEXES[0]);
    let index = block_on(&w.time, open).unwrap();
    index.apply(1, rows).unwrap();
    index.freeze(1).unwrap();
    index.maintain().unwrap();
    index.seal(1, 0).unwrap();
    index.caught_up();
    index
}

/// An index of `rows`, whose keys are their numbers.
fn numbered(dims: u16, rows: &[Vec<f32>]) -> SearchIndex {
    let row = |(n, v): (u32, &Vec<f32>)| change(&n.to_be_bytes(), Some(v.clone()), NONE);
    let of = definition(dims, Similarity::Euclidean, &[]).unwrap();
    sealed(&of, (0..).zip(rows).map(row).collect())
}

/// The vectors (n, 0) for 0 to 999, of which those in `gone` were deleted.
fn line(gone: std::ops::Range<u32>) -> SearchIndex {
    let rows: Vec<_> = (0..1000).map(|n| vec![n as f32, 0.0]).collect();
    let index = numbered(2, &rows);
    let gone = gone.map(|n| change(&n.to_be_bytes(), None, NONE));
    index.apply(2, gone.collect()).unwrap();
    index.caught_up();
    index
}

/// The `rows` rows that are nearest to `vector`, `depth` of each segment looked at closely.
fn look(
    index: &SearchIndex,
    vector: Vec<f32>,
    rows: usize,
    depth: usize,
    share: usize,
) -> Option<Vec<u32>> {
    let near = Near {
        vector,
        rows,
        depth,
        share,
        beside: Vec::new(),
    };
    let Nearest::First(found) = nearest(index, 2, &near, || Ok(Vec::new()), |_| Ok(())).unwrap()?
    else {
        unreachable!("there are no conditions")
    };
    let number = |k: &Vec<u8>| u32::from_be_bytes(k[..].try_into().unwrap());
    Some(found.iter().map(number).collect())
}

/// The rows that are nearest to (`x`, 0), by number.
fn near(index: &SearchIndex, x: f32, rows: usize, share: usize) -> Option<Vec<u32>> {
    let mut found = look(index, vec![x, 0.0], rows, rows, share)?;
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

/// Among vectors that lie everywhere, the depth a search has by itself misses some of the nearest.
#[test]
fn a_greater_depth_finds_more() {
    const N: u32 = 6000;
    const DIMS: u16 = 24;
    let mut x = 7u64;
    let mut any = || {
        x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (x >> 40) as f32 / (1u32 << 24) as f32
    };
    let rows: Vec<Vec<f32>> = (0..N).map(|_| (0..DIMS).map(|_| any()).collect()).collect();
    let index = numbered(DIMS, &rows);
    let found = |depth| -> usize {
        let of = |q: &Vec<f32>| {
            let far = |v: &Vec<f32>| -> f32 { v.iter().zip(q).map(|(a, b)| (a - b).powi(2)).sum() };
            let mut near: Vec<(f32, u32)> = rows.iter().map(far).zip(0..).collect();
            near.sort_by(|a, b| a.0.total_cmp(&b.0));
            let near: Vec<u32> = near[..10].iter().map(|n| n.1).collect();
            let hits = look(&index, q.clone(), 10, depth, 1).unwrap();
            hits.iter().filter(|h| near.contains(h)).count()
        };
        rows[..30].iter().map(of).sum()
    };
    let (few, many) = (found(10), found(400));
    assert!((270..295).contains(&few) && many > 297, "{few} {many}");
}
