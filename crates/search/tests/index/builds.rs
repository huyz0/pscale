//! What a build of an index of vectors holds is enough for what it writes.

use pscale_search::columns::NONE;
use pscale_search::index::Build;
use pscale_search::vectors::{Similarity, change, definition};
use pscale_search::words::{self, Words};
use pscale_search::{IndexError, Memory, PackRef, PackWriter, Room};

use crate::world::{INDEXES, World};

/// Rows are added until there is no memory for more. The segment of those is written then, whose files
/// have every vector twice: as it is, and in its cluster.
#[test]
fn a_build_that_took_all_its_memory_still_writes() {
    let w = World::new(3);
    let mut seed = 1_u32;
    let mut number = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1 << 24) as f32
    };
    for (dims, limit) in [(16, 12 << 20), (128, 24 << 20), (512, 24 << 20)] {
        let memory = Memory::new(limit);
        let room = Room::new(&w.instances[0].cache, INDEXES[0].0, &memory);
        let of = definition(dims, Similarity::Euclidean, &[]).unwrap();
        let mut build = Build::new(&room, &of, None).unwrap();
        let mut rows = 0_u32;
        loop {
            let vector = (0..dims).map(|_| number()).collect();
            let row = change(&rows.to_be_bytes(), Some(vector), NONE);
            match build.add(1, vec![row]) {
                Ok(()) => rows += 1,
                Err(IndexError::Memory) => break,
                Err(e) => panic!("{e:?}"),
            }
        }
        assert!(rows > 1000, "{rows} rows of {dims}");
        let mut pack = PackWriter::new(PackRef::new(7, 1, 1, 99), &*w.keys, vec![]);
        let segment = build.write(&mut pack);
        assert!(
            matches!(segment, Ok(Some(_))),
            "{dims}: {:?}",
            segment.err()
        );
    }
}

/// The files have each key twice, of which long ones are most of a row.
#[test]
fn a_build_of_rows_with_long_keys_still_writes() {
    let w = World::new(3);
    for (limit, words) in [(12 << 20, 1), (24 << 20, 1), (24 << 20, 40)] {
        let memory = Memory::new(limit);
        let room = Room::new(&w.instances[0].cache, INDEXES[0].0, &memory);
        let of = words::definition(&[]).unwrap();
        let mut build = Build::new(&room, &of, None).unwrap();
        let mut rows = 0_u32;
        loop {
            let key = format!("{}{rows}", "k".repeat(1500));
            let all: Vec<_> = (0..words).map(|i| format!("w{i}x{}", rows % 97)).collect();
            let all = Words::Of(all.iter().map(String::as_bytes).collect());
            match build.add(1, vec![words::change(key.as_bytes(), Some(all), NONE)]) {
                Ok(()) => rows += 1,
                Err(IndexError::Memory) => break,
                Err(e) => panic!("{e:?}"),
            }
        }
        assert!(rows as usize * 1500 > limit / 16, "{rows} rows of {words}");
        let mut pack = PackWriter::new(PackRef::new(7, 1, 1, 99), &*w.keys, vec![]);
        let segment = build.write(&mut pack);
        assert!(
            matches!(segment, Ok(Some(_))),
            "{limit}: {:?}",
            segment.err()
        );
    }
}
