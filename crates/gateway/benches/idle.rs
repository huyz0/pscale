//! A sweep over many open databases ([`Gateway::close_idle`]): the time while none is to be closed, and
//! when all are, in microseconds; and for each hold of the lock, of 1,024 databases, on average.
//!
//!   idle [databases]

#![allow(clippy::print_stdout)]

#[path = "../../store/tests/common/mod.rs"]
mod common;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use pscale_gateway::{Gateway, Settings};
use pscale_sim::{Clock, SimTime};
use pscale_wire::scram::Verifier;
use pscale_wire::startup::Startup;
use pscale_wire::testkit::CountingRandom;
use pscale_wire::{CancelFlag, Service};

struct Still;

impl Clock for Still {
    fn now(&self) -> SimTime {
        SimTime::from_nanos(1_706_788_800_000_000_000)
    }
}

async fn sweeps(databases: usize) {
    let store = common::open(&common::Disk::default());
    let verifier = Verifier::from_password("p", b"0123456789abcdef", 16);
    let users = BTreeMap::from([("ann".to_string(), verifier)]);
    let random = || Box::new(CountingRandom(0)) as Box<_>;
    let settings = Settings::default();
    let g = Gateway::new(store, Still, users, [7; 32], random, settings);
    for d in 0..databases {
        let database = format!("d{d}");
        g.databases().ensure_here(&database).await.unwrap();
        let startup = Startup {
            user: "ann".into(),
            database,
            ..Startup::default()
        };
        drop(g.open(&startup, 1, CancelFlag::new()).await.unwrap());
    }
    assert_eq!(g.open_databases(), databases);
    let holds = (databases / 1_024 + 1) as f64;
    let sweep = async |seconds, what: &str, closes| {
        let begun = Instant::now();
        let closed = g.close_idle(Duration::from_secs(seconds)).await;
        let us = begun.elapsed().as_secs_f64() * 1e6;
        assert_eq!(closed, closes);
        println!("{what}: {us:.0} us, {:.0} us a hold", us / holds);
    };
    sweep(0, "first look", 0).await;
    sweep(30, "none closed", 0).await;
    sweep(31, "none closed", 0).await;
    sweep(60, "all closed", databases).await;
}

fn main() {
    let databases = std::env::args().nth(1).and_then(|n| n.parse().ok());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(sweeps(databases.unwrap_or(100_000)));
}
