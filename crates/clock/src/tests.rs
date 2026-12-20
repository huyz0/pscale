use std::cell::Cell;
use std::time::Duration;

use pscale_sim::{Clock, SimTime};

use super::*;

struct Fixed(Cell<u64>);

impl Fixed {
    fn at_micros(us: u64) -> Self {
        Fixed(Cell::new(us * 1_000))
    }
    fn set_micros(&self, us: u64) {
        self.0.set(us * 1_000);
    }
}

impl Clock for Fixed {
    fn now(&self) -> SimTime {
        SimTime::from_nanos(self.0.get())
    }
}

#[test]
fn layout_is_micros_then_logical() {
    let t = Timestamp::from_parts(5, 3);
    assert_eq!(t.as_u64(), (5 << 10) | 3);
    assert_eq!(t.micros(), 5);
    assert_eq!(t.logical(), 3);
    assert_eq!(Timestamp::from_u64(t.as_u64()), t);
}

#[test]
fn integer_order_is_hlc_order() {
    let a = Timestamp::from_parts(1, 1023);
    let b = Timestamp::from_parts(2, 0);
    assert!(a < b);
    assert!(a.as_u64() < b.as_u64());
    assert_eq!(
        a.next(),
        b,
        "a logical overflow carries into the microseconds"
    );
}

#[test]
fn logical_part_is_truncated_to_its_bits() {
    assert_eq!(
        Timestamp::from_parts(1, 1024 + 7),
        Timestamp::from_parts(1, 7)
    );
}

#[test]
fn reserved_values() {
    assert_eq!(Timestamp::ZERO.as_u64(), 0);
    assert_eq!(Timestamp::MAX.as_u64(), u64::MAX);
    assert_eq!(Timestamp::MAX.next(), Timestamp::MAX, "saturates");
}

#[test]
fn displays_micros_and_logical() {
    assert_eq!(Timestamp::from_parts(12, 3).to_string(), "12.3");
}

#[test]
fn now_follows_physical_time() {
    let clock = Fixed::at_micros(100);
    let mut hlc = Hlc::new(Duration::from_millis(10));
    assert_eq!(hlc.now(&clock), Timestamp::from_parts(100, 0));
    clock.set_micros(250);
    assert_eq!(hlc.now(&clock), Timestamp::from_parts(250, 0));
}

#[test]
fn now_is_strictly_increasing_when_physical_time_stalls_or_goes_back() {
    let clock = Fixed::at_micros(100);
    let mut hlc = Hlc::new(Duration::from_millis(10));
    let a = hlc.now(&clock);
    let b = hlc.now(&clock);
    clock.set_micros(50);
    let c = hlc.now(&clock);
    assert!(a < b && b < c, "{a} {b} {c}");
    assert_eq!(c, Timestamp::from_parts(100, 2));
}

#[test]
fn floor_lifts_every_later_timestamp_above_it() {
    let clock = Fixed::at_micros(100);
    let mut hlc = Hlc::new(Duration::from_millis(10));
    let floor = Timestamp::from_parts(5_000, 7);
    hlc.raise_floor(floor);
    assert!(hlc.now(&clock) > floor);
    hlc.raise_floor(Timestamp::from_parts(1, 0));
    assert!(
        hlc.now(&clock) > floor,
        "a lower floor never lowers the clock"
    );
    assert!(hlc.last() > floor);
}

#[test]
fn observe_takes_a_remote_timestamp_within_max_offset() {
    let clock = Fixed::at_micros(1_000);
    let mut hlc = Hlc::new(Duration::from_millis(10));
    let remote = Timestamp::from_parts(1_000 + 10_000, 0);
    assert_eq!(hlc.observe(&clock, remote), Ok(()));
    assert!(hlc.now(&clock) > remote);
}

#[test]
fn observe_refuses_a_remote_timestamp_beyond_max_offset() {
    let clock = Fixed::at_micros(1_000);
    let mut hlc = Hlc::new(Duration::from_millis(10));
    let remote = Timestamp::from_parts(1_000 + 10_001, 0);
    let err = hlc.observe(&clock, remote).unwrap_err();
    assert_eq!(
        err,
        ClockError::AheadOfMaxOffset {
            remote,
            local_micros: 1_000
        }
    );
    assert!(err.to_string().contains("max_offset"));
    assert!(
        hlc.now(&clock) < remote,
        "a refused timestamp does not move the clock"
    );
}

#[test]
fn max_offset_is_reported() {
    assert_eq!(
        Hlc::new(Duration::from_millis(250)).max_offset(),
        Duration::from_millis(250)
    );
}

#[test]
fn physical_time_saturates_at_the_largest_timestamp() {
    let clock = Fixed(Cell::new(u64::MAX));
    let mut hlc = Hlc::new(Duration::from_millis(10));
    let t = hlc.now(&clock);
    assert!(t.micros() > 0);
    assert!(t < Timestamp::MAX);
}
