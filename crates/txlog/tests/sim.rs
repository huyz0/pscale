//! The txlog in the simulator: six voters two per AZ on the Tokyo profile.

mod common;

use std::time::Duration;

use common::cluster::{Shared, TxNode, check_end, world};
use pscale_sim::{Config, SimTime, World};
use pscale_txlog::Settings;

fn tokyo() -> pscale_sim::Profile {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../profiles/aws-ap-northeast-1.toml"
    ))
    .expect("the profile");
    pscale_sim::Profile::parse(&text).expect("a valid profile")
}

fn run_for(w: &mut World<TxNode>, d: Duration) {
    let until = w.now() + d;
    w.run_until(until);
}

fn healthy(seed: u64) -> (World<TxNode>, Shared) {
    let (mut w, shared) = world(
        tokyo(),
        Config::new(seed),
        Settings::new(),
        300,
        Duration::from_millis(4),
    );
    run_for(&mut w, Duration::from_secs(8));
    (w, shared)
}

#[test]
fn a_healthy_group_acknowledges_every_record_and_every_voter_applies_it() {
    let (w, shared) = healthy(1);
    let o = shared.oracle.borrow();
    assert!(o.submitted > 100, "submitted {}", o.submitted);
    assert_eq!(
        o.acked.len() as u64,
        o.submitted,
        "every record taken is acknowledged"
    );
    drop(o);
    check_end(&w, &shared);
    assert!(w.now() > SimTime::ZERO);
}
