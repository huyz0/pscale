//! A tap that is emptied by one thread while another commits.

use pscale_bucket::Parts;
use pscale_clock::Timestamp;
use pscale_sst::KeyRange;

fn fill(parts: &mut Parts, keys: std::ops::Range<u16>, t: u64) {
    let writes = keys.map(|k| (Box::from(k.to_be_bytes()), Some(Box::from([0; 8]))));
    let ts = Timestamp::from_u64(t);
    parts.apply_sorted(ts, writes.collect()).unwrap();
}

/// Whoever commits holds the lock of the memory, and must not wait for one who takes a whole part.
#[test]
fn commits_go_on_while_much_is_taken() {
    let mut parts = Parts::new();
    for t in 1..=20 {
        fill(&mut parts, 0..10_000, t);
    }
    let mut tap = parts.tap(KeyRange::all(), 0, usize::MAX).unwrap();
    assert!(!parts.copy(&mut tap));
    parts.freeze(1);
    let started = std::sync::Barrier::new(2);
    let mut during = 0;
    std::thread::scope(|s| {
        let taking = s.spawn(|| {
            started.wait();
            tap.take().unwrap()
        });
        started.wait();
        for t in 100.. {
            fill(&mut parts, 0..1, t);
            if taking.is_finished() {
                break;
            }
            during += 1;
        }
        assert!(taking.join().unwrap().iter().count() >= 200_000);
    });
    assert!(during > 100, "{during} commits");
}
