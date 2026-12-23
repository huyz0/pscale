//! What fails: damage, a store that is down, too little memory, a revocation.

use pscale_cache::{BlockDevice, PAGE};

use super::*;

/// AC-6: the error is told, nothing stays, and the next one works.
#[test]
fn an_open_that_fails_keeps_nothing() {
    let r = rig();
    let files = one(9 * MIB);
    let at = r.put(&[(1, &files), (2, &files)]);
    let other = r.open(2, &at[1..]).unwrap();
    let before = r.mapped();

    r.store.set_faults(Faults {
        server_error: 1.0,
        ..Faults::NONE
    });
    let e = error(r.open(1, &at[..1]));
    assert!(
        matches!(
            cause(&e),
            Some(BlobError::Exhausted(_) | BlobError::Server(_))
        ),
        "{e:?}"
    );
    assert_eq!(r.mapped(), before);
    r.store.set_faults(Faults::NONE);

    // In the second GET's range, so the first is there already.
    let far = at[0].region.offset + 8 * MIB as u64 + 100_000;
    r.damage(far);
    let e = error(r.open(1, &at[..1]));
    assert!(matches!(cause(&e), Some(BlobError::Integrity(_))), "{e:?}");
    assert_eq!(r.mapped(), before);
    r.damage(far);

    r.keys.revoke(1);
    assert!(matches!(error(r.open(1, &at[..1])), Error::Revoked(1)));
    assert_eq!(r.mapped(), before);
    r.keys.grant(1);

    // Moved within the pack: intact, but not what belongs there.
    let gets = r.gets();
    let mut moved = at[0];
    moved.region.offset = at[1].region.offset;
    assert!(matches!(error(r.open(1, &[moved])), Error::Crypto));
    // Past the end of the object.
    moved.region.offset = at[1].region.offset + 64 * 1024;
    assert!(r.open(1, &[moved]).is_err());
    moved.region.offset = u64::MAX;
    assert!(matches!(error(r.open(1, &[moved])), Error::Corrupt(_)));
    assert!(r.gets() > gets);

    assert_eq!(files_of(&r.open(1, &at[..1]).unwrap()[0]), files);
    assert_eq!(r.mapped(), before);
    assert_eq!(files_of(&other[0]), files);
}

/// AC-1: of a damaged pack, the segments that the damage is in.
#[test]
fn damage_stays_in_its_segment() {
    let r = rig();
    let of: Vec<Files> = (0..5).map(|i| one(40_000 * i + 9)).collect();
    let at = r.put(&of.iter().map(|f| (1, f)).collect::<Vec<_>>());
    let len = r.store.peek(&NAME.key()).unwrap().len() as u64;
    for damaged in (0..len).step_by(4_099) {
        r.damage(damaged);
        // Nothing of it is cached yet.
        let fresh = cache(&r.time, &r.store, &MemDevice::new(64 << 20), 64 * MIB);
        for (at, files) in at.iter().zip(&of) {
            let region = at.region.offset..at.region.offset + at.region.stored();
            let got = block_on(&r.time, open(&fresh, &r.keys, &room_in(&fresh, 1), &[*at]));
            match got {
                Ok(dirs) => assert_eq!(files_of(&dirs[0]), *files),
                Err(e) => assert!(matches!(cause(&e), Some(BlobError::Integrity(_)))),
            }
            let bad =
                block_on(&r.time, open(&fresh, &r.keys, &room_in(&fresh, 1), &[*at])).is_err();
            assert_eq!(bad, region.contains(&damaged));
        }
        r.damage(damaged);
    }
}

#[test]
fn an_open_that_does_not_fit_asks_for_nothing() {
    let mut r = rig();
    let at = r.put(&[
        (1, &one(5 * MIB)),
        (1, &one(5 * MIB + 1)),
        (1, &one(5 * MIB)),
    ]);
    r.cache = cache(&r.time, &r.store, &MemDevice::new(64 << 20), 12 * MIB);
    let e = error(r.open(1, &at));
    assert!(
        matches!(cause(&e), Some(BlobError::PagesExhausted)),
        "{e:?}"
    );
    assert_eq!(r.gets(), 0);
    let held = r.open(1, &at[..1]).unwrap();
    assert!(r.open(1, &at[1..]).is_err());
    drop(held);
    assert!(r.open(1, &at[..1]).is_ok());

    // Nor does a file that outgrows it.
    let dir = PackDirectory::create(r.room(1));
    let mut out = dir.create_output("a").unwrap();
    out.write_bytes(&bytes(1, 13 * MIB));
    let e = out.close().unwrap_err();
    assert!(e.to_string().contains("exhausted"), "{e}");
    drop(dir);
    assert!(r.open(1, &at[..1]).is_ok());
}

/// AC-13: a database's budget holds the files, those being written, and the reads under way.
#[test]
fn a_database_stays_within_its_budget() {
    let r = rig();
    let at = r.put(&[(1, &one(5 * MIB)), (2, &one(10))]);
    let memory = Memory::new(10 * MIB);
    let room = Room::new(&r.cache, 1, &memory);
    let open_in = |room: &Room, at: &[Placed]| block_on(&r.time, open(&r.cache, &r.keys, room, at));
    let e = error(open_in(&room, &at[..1]));
    assert!(
        matches!(cause(&e), Some(BlobError::PagesExhausted)),
        "{e:?}"
    );
    assert_eq!((r.gets(), memory.used()), (0, 0));

    let memory = Memory::new(11 * MIB);
    let room = Room::new(&r.cache, 1, &memory);
    let dirs = open_in(&room, &at[..1]).unwrap();
    let len = (at[0].region.len as usize).next_multiple_of(PAGE);
    assert_eq!(memory.used(), len, "the files only, once it is open");
    let new = PackDirectory::create(room);
    let mut out = new.create_output("a").unwrap();
    out.write_bytes(&bytes(1, 7 * MIB));
    assert!(out.close().is_err());
    assert_eq!(memory.used(), len);
    // Another database's is its own.
    assert!(r.open(2, &at[1..]).is_ok());
    let input = dirs[0].open("_0.cfs").unwrap();
    drop((dirs, new));
    assert_eq!(memory.used(), len);
    drop(input);
    assert_eq!(memory.used(), 0);
}

/// AC-7, what of it is the directory's.
#[test]
fn a_revocation_ends_reads_writes_and_opens() {
    let r = rig();
    let files = one(9 * MIB);
    let at = r.put(&[(1, &files), (2, &files)]);
    let other = r.open(2, &at[1..]).unwrap();
    let opened = r.open(1, &at[..1]).unwrap().remove(0);
    let input = opened.open("_0.cfs").unwrap();
    let writing = PackDirectory::create(r.room(1));
    write(&writing, &one(10));
    let mut out = writing.create_output("a").unwrap();
    out.write_bytes(&bytes(1, 100_000));
    let mut late = writing.create_output("b").unwrap();
    late.write_bytes(b"in its buffer");

    let revoked = r.cache.revoke(1);
    assert!(revoked.pinned > 0);
    assert!(opened.open("_0.cfs").is_err());
    assert!(writing.create_output("c").is_err());
    out.write_bytes(&bytes(1, 100_000));
    assert!(out.close().is_err());
    assert!(late.close().is_err());
    let mut w = PackWriter::new(NAME, &r.keys, Vec::new());
    assert!(matches!(writing.seal_into(&mut w), Err(Error::Revoked(1))));
    assert!(w.is_empty());
    // A search under way still reads what it holds.
    assert_eq!(input[..], files[0].1[..]);
    let held = |r: &Rig| block_on(&r.time, r.cache.wait_unpinned(&revoked, Duration::ZERO));
    drop((opened, writing));
    assert!(held(&r) > 0);
    drop(input);
    assert_eq!(held(&r), 0);
    assert_eq!(files_of(&other[0]), files);
    // Granted again.
    assert_eq!(files_of(&r.open(1, &at[..1]).unwrap()[0]), files);
}

/// AC-7: a revocation at any moment of an open leaves nothing of it.
#[test]
fn a_revocation_during_an_open_keeps_nothing() {
    let r = rig();
    let at = r.put(&[(1, &one(20 * MIB))]);
    r.store.set_faults(Faults {
        latency: Duration::from_millis(10),
        per_mib: Duration::from_millis(1),
        ..Faults::NONE
    });
    let mut ends = [0, 0];
    for ms in 0..25 {
        let fresh = cache(&r.time, &r.store, &MemDevice::new(64 << 20), 64 * MIB);
        let (got, report) = block_on(&r.time, async {
            let revoke = async {
                r.time.sleep(Duration::from_millis(ms)).await;
                fresh.revoke(1)
            };
            join(open(&fresh, &r.keys, &room_in(&fresh, 1), &at), revoke).await
        });
        match got {
            Err(e) => assert!(matches!(e, Error::Revoked(1)), "{e:?}"),
            // It was done before: the holder finds out.
            Ok(dirs) => {
                assert!(dirs[0].open("_0.cfs").is_err());
                ends[1] += 1;
                continue;
            }
        }
        ends[0] += 1;
        let left = block_on(&r.time, fresh.wait_unpinned(&report, Duration::ZERO));
        assert_eq!(left, 0);
    }
    assert!(ends.iter().all(|n| *n > 0), "{ends:?}");
}

/// A pack that seems to end between two blocks is not kept that way.
#[test]
fn a_short_answer_is_not_kept() {
    let r = rig();
    let files = one(3 * BLOCK);
    let at = r.put(&[(1, &files)]);
    let whole = r.store.peek(&NAME.key()).unwrap();
    let second = at[0].region.blocks().nth(1).unwrap().offset;
    r.store.poke(&NAME.key(), whole.slice(..second as usize));
    let e = error(r.open(1, &at));
    assert!(matches!(cause(&e), Some(BlobError::Integrity(_))), "{e:?}");
    r.store.poke(&NAME.key(), whole);
    assert_eq!(files_of(&r.open(1, &at).unwrap()[0]), files);
}

/// What NVMe gives back wrong is read from the store again, and only that.
#[test]
fn damage_on_nvme_is_read_again() {
    let r = rig();
    let files = one(20 * MIB);
    let at = r.put(&[(1, &files)]);
    r.open(1, &at).unwrap();
    assert_eq!(r.gets(), 3);
    r.cache.shutdown();

    let object = r.store.peek(&NAME.key()).unwrap();
    let mark = &object[10 * MIB..][..64];
    let mut some = vec![0; 128 * MIB];
    r.device.read_at(&mut some, 0).unwrap();
    let found = some.windows(64).position(|w| w == mark).unwrap();
    let sector = found / 4096 * 4096;
    some[found] ^= 1;
    r.device
        .write_at(&some[sector..][..4096], sector as u64)
        .unwrap();

    let again = cache(&r.time, &r.store, &r.device, 64 * MIB);
    let room = room_in(&again, 1);
    for _ in 0..2 {
        let dirs = block_on(&r.time, open(&again, &r.keys, &room, &at)).unwrap();
        assert_eq!(files_of(&dirs[0]), files);
        assert_eq!(r.gets(), 4);
    }
}

/// An open lets others go on between its reads from NVMe: a revocation then ends it there.
#[test]
fn an_open_from_nvme_does_not_hold_up_a_revocation() {
    let r = rig();
    let at = r.put(&[(1, &one(20 * MIB))]);
    r.open(1, &at).unwrap();
    let gets = r.gets();
    let room = r.room(1);
    let (got, _) = block_on(&r.time, async {
        join(open(&r.cache, &r.keys, &room, &at), async {
            r.cache.revoke(1)
        })
        .await
    });
    assert!(matches!(error(got), Error::Revoked(1)));
    assert_eq!(r.gets(), gets);
}
