use super::super::{PageSettings, PageSink};
use super::*;

const MIB: usize = 1 << 20;

fn pages(span_bytes: usize) -> Pages {
    locked(span_bytes, PageLock::AllowUnlocked)
}

fn locked(span_bytes: usize, lock: PageLock) -> Pages {
    Pages::new(&PageSettings {
        arena_bytes: 4 * PAGE,
        overflow_bytes: 0,
        span_bytes,
        lock,
    })
    .expect("locks")
}

fn grant(p: &Pages, db: u64) -> Grant {
    Grant::new(p.begin(db))
}

fn refused(got: Result<Span, BlobError>) -> BlobError {
    got.err().expect("refused")
}

#[test]
fn a_span_is_contiguous_and_zero_whatever_its_size() {
    let p = pages(64 * MIB);
    let g = grant(&p, 1);
    for len in [
        0,
        1,
        PAGE,
        PAGE + 1,
        SHARED - PAGE,
        SHARED - 1,
        SHARED,
        SHARED + 1,
    ] {
        for _ in 0..2 {
            let mut s = g.span(len).unwrap();
            assert_eq!(s.as_ref().len(), len);
            assert!(s.as_ref().iter().all(|b| *b == 0), "{len}: not zeroed");
            s.bytes_mut().fill(7);
            assert!(s.as_ref().iter().all(|b| *b == 7));
        }
    }
    assert_eq!(p.span_bytes(), EXTENT, "large ones are unmapped");
}

#[test]
fn small_spans_share_a_mapping() {
    let p = pages(2 * EXTENT);
    let g = grant(&p, 1);
    let n = EXTENT / MIB;
    let mut many: Vec<_> = (0..n).map(|_| g.span(MIB).unwrap()).collect();
    assert_eq!(p.span_bytes(), EXTENT);
    many.push(g.span(1).unwrap());
    assert_eq!(p.span_bytes(), 2 * EXTENT);
    // Room in an older one is used before there is another.
    many.swap_remove(0);
    many.extend((0..n - 1).map(|_| g.span(MIB).unwrap()));
    many.push(g.span(MIB).unwrap());
    assert_eq!(p.span_bytes(), 2 * EXTENT);
    // The older goes with its last span, the newest stays for the next.
    drop(many);
    assert_eq!(p.span_bytes(), EXTENT);
}

#[test]
fn spans_and_blocks_do_not_take_each_others_room() {
    let p = pages(10 * MIB);
    let g = grant(&p, 1);
    let large = g.span(5 * MIB).unwrap();
    let small = g.span(MIB).unwrap();
    assert_eq!(
        p.span_bytes(),
        10 * MIB,
        "the shared mapping takes what is left"
    );
    assert!(matches!(
        refused(g.span(5 * MIB)),
        BlobError::PagesExhausted
    ));
    assert!(matches!(
        refused(g.span(usize::MAX)),
        BlobError::PagesExhausted
    ));
    let t = p.begin(1);
    let mut sink = PageSink::new(&p, &t);
    sink.alloc(4 * PAGE).expect("the arena is free");
    assert!(matches!(
        refused(g.span(4 * MIB + 1)),
        BlobError::PagesExhausted
    ));
    let rest: Vec<_> = (0..4).map(|_| g.span(MIB).unwrap()).collect();
    assert!(matches!(refused(g.span(1)), BlobError::PagesExhausted));

    // An empty shared mapping makes way.
    drop((rest, small));
    assert_eq!(p.span_bytes(), 10 * MIB);
    let more = g.span(5 * MIB).unwrap();
    assert_eq!(p.span_bytes(), 10 * MIB);
    drop((large, more));
    assert_eq!(p.span_bytes(), 0);
    assert!(g.span(10 * MIB).is_ok());
}

#[test]
fn a_revocation_ends_the_grant_and_waits_for_its_spans() {
    let p = pages(64 * MIB);
    let (g, other) = (grant(&p, 1), grant(&p, 2));
    let span = g.span(100).unwrap();
    assert_eq!((g.db(), span.grant().db()), (1, 1));
    let generation = p.bump(1);
    assert!(matches!(g.check(), Err(BlobError::Revoked)));
    assert!(matches!(refused(g.span(1)), BlobError::Revoked));
    assert!(other.check().is_ok() && other.span(1).is_ok());
    // Granted again: the old grant stays ended, however many other revocations there are.
    let again = grant(&p, 1);
    p.bump(3);
    assert!(again.check().is_ok() && again.span(1).is_ok());
    assert!(matches!(g.check(), Err(BlobError::Revoked)));
    assert_eq!(p.pinned(1, generation), 1);
    drop(g);
    assert_eq!(p.pinned(1, generation), 1, "its span still is");
    drop(span);
    assert_eq!(p.pinned(1, generation), 0);
}

#[cfg(target_os = "linux")]
#[test]
fn the_kernel_holds_spans_locked_and_out_of_core_dumps() {
    // Many systems let a process lock 8 MiB: a mapping takes no more than there may be.
    for (len, most) in [(PAGE, 16 * PAGE), (SHARED + PAGE, SHARED + PAGE)] {
        let p = locked(most, PageLock::Required);
        let g = grant(&p, 1);
        let s = g.span(len).unwrap();
        let (kb, flags) = super::super::tests::smaps_of(s.as_ref().as_ptr() as usize);
        assert!(kb as usize * 1024 >= len, "{kb} kB of {len}");
        for flag in ["lo", "dd"] {
            assert!(flags.split(' ').any(|f| f == flag), "{flag}: {flags}");
        }
    }
}

#[test]
fn what_is_reserved_leaves_less_for_spans() {
    let p = pages(2 * EXTENT);
    let g = grant(&p, 1);
    assert!(g.reserve(2 * EXTENT + 1).is_err());
    assert!(g.reserve(usize::MAX).is_err());
    let mut kept = g.reserve(EXTENT).unwrap();
    assert_eq!((kept.bytes(), p.span_bytes()), (EXTENT, EXTENT));
    // The mapping that small spans left for the next goes, if its room is asked for.
    drop(g.span(1).unwrap());
    assert_eq!(p.span_bytes(), 2 * EXTENT);
    let more = g.reserve(EXTENT).unwrap();
    assert_eq!(p.span_bytes(), 2 * EXTENT);
    refused(g.span(1));
    drop(more);

    let span = g.span(1).unwrap();
    assert!(g.reserve(1).is_err());
    kept.shrink(EXTENT + 1);
    assert_eq!(kept.bytes(), EXTENT);
    kept.shrink(EXTENT - 1);
    assert_eq!((kept.bytes(), p.span_bytes()), (EXTENT - 1, 2 * EXTENT - 1));
    let one = g.reserve(1).unwrap();
    assert!(g.reserve(1).is_err());
    drop((one, kept, span));
    assert_eq!(p.span_bytes(), EXTENT);

    // Those of a database whose key is revoked get none.
    p.bump(1);
    assert!(g.reserve(1).is_err());
}
