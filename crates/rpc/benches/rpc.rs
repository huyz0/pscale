//! What a request and its answer cost, and how fast large answers and messages go, over a pipe in
//! memory: the crate's own work without the network or TLS.

#[path = "../tests/common/mod.rs"]
mod common;

use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;
use common::{Echo, LIMIT, Pipes, ms, start};
use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_rpc::{Channel, Handler, NodeId, Settings};
use tokio::runtime::Builder;

#[derive(Default)]
struct Count(AtomicU64);

impl Handler for Count {
    fn message(&self, _: NodeId, m: Bytes) {
        self.0.fetch_add(m.len() as u64, Ordering::Relaxed);
    }
    fn channel(
        &self,
        from: NodeId,
        c: Channel,
    ) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
        Echo::default().channel(from, c)
    }
}

fn rpc(c: &mut Criterion) {
    let rt = Builder::new_current_thread().enable_all().build().unwrap();
    let (a, _b, count) = rt.block_on(async {
        let (pipes, count) = (Pipes::default(), Arc::<Count>::default());
        let a = start(1, &pipes, &[2], Settings::default(), Arc::<Echo>::default());
        let b = start(2, &pipes, &[1], Settings::default(), count.clone());
        while !a.is_connected(2) {
            ms(10).await;
        }
        (a, b, count)
    });
    let mut g = c.benchmark_group("rpc");
    let one = rt.block_on(async { a.open(2).unwrap() });
    for size in [100, 100_000] {
        let m = vec![1; size];
        g.throughput(Throughput::Bytes(2 * size as u64));
        g.bench_function(format!("ask_{size}"), |b| {
            b.iter(|| {
                rt.block_on(async {
                    one.send(&m).await.unwrap();
                    black_box(one.recv(LIMIT).await.unwrap())
                })
            })
        });
    }
    g.throughput(Throughput::Elements(1));
    g.bench_function("open_ask_100", |b| {
        b.iter(|| {
            rt.block_on(async {
                let c = a.open(2).unwrap();
                c.send(&[1; 100]).await.unwrap();
                c.finish();
                black_box(c.recv(LIMIT).await.unwrap())
            })
        })
    });
    for size in [200, 256 << 10] {
        let m = vec![1; size];
        g.throughput(Throughput::Bytes(size as u64));
        g.bench_function(format!("message_{size}"), |b| {
            b.iter(|| {
                rt.block_on(async {
                    let before = count.0.load(Ordering::Relaxed);
                    assert!(a.message(2, &m));
                    while count.0.load(Ordering::Relaxed) == before {
                        tokio::task::yield_now().await;
                    }
                })
            })
        });
    }
    g.finish();
}

criterion_group!(benches, rpc);
criterion_main!(benches);
