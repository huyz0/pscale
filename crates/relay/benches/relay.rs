//! A query's round trip through one node, and through two: what passing it on costs beside the
//! front end itself. Everything runs on one thread over pipes in memory, so without the kernel's
//! part and TLS.

#[path = "../tests/common/line.rs"]
mod line;
#[path = "../../rpc/tests/common/mod.rs"]
mod pipes;

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_relay::{MAX_FIRST, Nodes, Relay, Settings};
use pscale_rpc::{Channel, Handler, Network, NodeId};
use pscale_wire::testkit::{ConstService, log_in, message};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::runtime::{Builder, Runtime};

type Way = Arc<OnceLock<Weak<Network>>>;

/// Node 2 serves everything.
struct Second(Way);

impl Nodes for Second {
    type Home = ();

    async fn find(&self, _: &str) -> Option<()> {
        Some(())
    }

    async fn serving(&self, (): &()) -> Option<NodeId> {
        Some(2)
    }

    fn is_still(&self, (): &(), _: NodeId) -> bool {
        true
    }

    fn open(&self, node: NodeId) -> Option<Channel> {
        self.0.get()?.upgrade()?.open(node)
    }
}

struct Host(Arc<Relay<ConstService, Second>>);

impl Handler for Host {
    fn message(&self, _: NodeId, _: bytes::Bytes) {}

    fn channel(&self, _: NodeId, c: Channel) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let relay = Arc::clone(&self.0);
        Box::pin(async move {
            if let Ok(Some(first)) = c.recv(MAX_FIRST).await {
                relay.host(c, first).await;
            }
        })
    }
}

/// Reads whole messages until one is `ReadyForQuery`; no row here holds what looks like one.
async fn answer(io: &mut DuplexStream, buf: &mut Vec<u8>) {
    while !buf.ends_with(b"Z\0\0\0\x05I") {
        let n = io.read_buf(buf).await.unwrap();
        assert!(n > 0, "the server closed");
    }
}

/// A client of node `at`, logged in, and what must live as long as it.
fn client(rt: &Runtime, at: NodeId) -> (DuplexStream, Vec<Arc<Network>>) {
    rt.block_on(async {
        let pipes = pipes::Pipes::default();
        let mut nets = Vec::new();
        let (mut io, there) = tokio::io::duplex(64 << 10);
        let mut there = Some(there);
        for node in [1, 2] {
            let way = Way::default();
            let relay = Relay::new(
                node,
                vec![1, 2],
                Arc::new(ConstService::default()),
                Second(Arc::clone(&way)),
                Settings::default(),
            );
            let relay = Arc::new(relay);
            let host = Arc::new(Host(Arc::clone(&relay)));
            let net = pipes::start(node, &pipes, &[1, 2], Default::default(), host);
            way.set(Arc::downgrade(&net)).unwrap();
            nets.push(net);
            if node == at {
                let line = line::Pipe(there.take().unwrap());
                tokio::spawn(async move { relay.serve(line).await });
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        log_in("postgres", "secret", async |input| {
            io.write_all(&input).await.unwrap();
            let mut got = Vec::with_capacity(4 << 10);
            if input.windows(3).any(|w| w == b",p=") {
                answer(&mut io, &mut got).await;
            } else {
                io.read_buf(&mut got).await.unwrap();
            }
            got
        })
        .await;
        (io, nets)
    })
}

fn round_trips(c: &mut Criterion) {
    let rt = Builder::new_current_thread().enable_all().build().unwrap();
    let mut group = c.benchmark_group("relay");
    let q = message(b'Q', b"select 1\0");
    for (name, at) in [("here", 2), ("passed on", 1)] {
        let (mut io, _nets) = client(&rt, at);
        let mut buf = Vec::new();
        for (what, n) in [("one query", 1), ("100 queries", 100)] {
            let all = q.repeat(n);
            group.throughput(Throughput::Elements(n as u64));
            group.bench_function(format!("{what}, {name}"), |b| {
                b.iter(|| {
                    rt.block_on(async {
                        buf.clear();
                        io.write_all(&all).await.unwrap();
                        let one = 6;
                        let mut ready = 0;
                        let mut from = 0;
                        while ready < n {
                            io.read_buf(&mut buf).await.unwrap();
                            while let Some(at) =
                                buf[from..].windows(one).position(|w| w == b"Z\0\0\0\x05I")
                            {
                                ready += 1;
                                from += at + one;
                            }
                        }
                    });
                });
            });
        }
    }
    group.finish();
}

criterion_group!(benches, round_trips);
criterion_main!(benches);
