//! Sessions with the gateways of a simulated cluster.

use std::time::Duration;

use pscale_crypto::{SecureRandom, SeededRandom};
use pscale_gateway::Gateway;
use pscale_sim::{Clock, Entropy, SimTime};
use pscale_wire::testkit::{CountingRandom, message, messages};
use pscale_wire::{Connection, Flow};

use crate::cluster::World;

/// The same instant for all, so that what is counted from it is the same on every node.
pub struct Still;

impl Clock for Still {
    fn now(&self) -> SimTime {
        SimTime::from_nanos(1_706_788_800_000_000_000)
    }
}

pub fn random() -> Box<dyn SecureRandom + Send> {
    Box::new(SeededRandom::new(Entropy::new(1)))
}

pub struct Client(pub Connection<Gateway>);

/// Lets `g` answer `sql`: the first column of the rows as text, or the error's fields.
pub async fn query(
    w: &mut World,
    g: &Gateway,
    c: &mut Client,
    sql: &str,
) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut rng = CountingRandom(0);
    c.0.feed(&message(b'Q', format!("{sql}\0").as_bytes()));
    let flow = w
        .until(Box::pin(c.0.process(g, &mut rng, &mut out)))
        .await
        .unwrap();
    let text = |b: &[u8]| String::from_utf8_lossy(b).replace('\0', " ");
    let mut rows = Vec::new();
    for (tag, body) in messages(&out) {
        match tag {
            b'E' => return Err(format!("{flow:?} {}", text(body))),
            b'D' => rows.push(text(&body[6..])),
            _ => {}
        }
    }
    assert_eq!(flow, Flow::Continue);
    Ok(rows)
}

/// Makes `leader` the only one that can lead, by cutting off whoever does instead.
pub fn give(w: &mut World, leader: u64) {
    for _ in 0..600 {
        let serving = w.serving(1);
        if serving == [leader] {
            w.net.lock().unwrap().alone.clear();
            return;
        }
        if let Some(&other) = serving.iter().find(|n| **n != leader) {
            w.net.lock().unwrap().alone = [other].into();
        }
        w.run(Duration::from_secs(1));
    }
    panic!("node {leader} never leads");
}
