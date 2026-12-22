//! Who gets in: over TCP and TLS, with certificates made here.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use common::{CLUSTER, Echo, LIMIT};
use pscale_rpc::{Network, NodeId, Refusal, Settings, Tls};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair, date_time_ymd};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{sleep, timeout};

type Authority = CertifiedIssuer<'static, KeyPair>;

fn authority() -> Authority {
    let mut p = CertificateParams::new([]).unwrap();
    p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    CertifiedIssuer::self_signed(p, KeyPair::generate().unwrap()).unwrap()
}

/// A node's certificate and key.
fn certificate(ca: &Authority, node: NodeId, expired: bool) -> (String, String) {
    let mut p = CertificateParams::new([format!("node-{node}.pscale.internal")]).unwrap();
    if expired {
        p.not_after = date_time_ymd(2020, 1, 1);
    }
    let key = KeyPair::generate().unwrap();
    let cert = p.signed_by(&key, ca).unwrap();
    (cert.pem(), key.serialize_pem())
}

fn tls(own: &(String, String), ca: &Authority, addresses: BTreeMap<NodeId, String>) -> Tls {
    let (cert, key) = own;
    Tls::new(
        cert.as_bytes(),
        key.as_bytes(),
        ca.pem().as_bytes(),
        addresses,
    )
    .unwrap()
}

fn run<T>(f: impl Future<Output = T>) -> T {
    let mut b = tokio::runtime::Builder::new_current_thread();
    b.enable_all().build().unwrap().block_on(f)
}

/// Node 2 on a port of its own, and what came of the last connection to it.
async fn serve(
    ca: &Authority,
) -> (
    String,
    Arc<Network>,
    Arc<Echo>,
    tokio::sync::mpsc::Receiver<String>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let echo = Arc::new(Echo {
        node: 2,
        ..Echo::default()
    });
    let t = tls(&certificate(ca, 2, false), ca, BTreeMap::new());
    let s = Settings::default();
    let net = Arc::new(Network::start(2, CLUSTER, [1], s, t.clone(), echo.clone()));
    let (tx, rx) = tokio::sync::mpsc::channel(100);
    let serving = Arc::clone(&net);
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let (t, tx, serving) = (t.clone(), tx.clone(), Arc::clone(&serving));
            tokio::spawn(async move {
                let end = match t.accept(tcp).await {
                    Ok(a) => serving.accept(a).await,
                    Err(e) => Refusal::Io(e),
                };
                let _ = tx.send(end.to_string()).await;
            });
        }
    });
    (address, net, echo, rx)
}

fn dial(address: &str, t: impl FnOnce(BTreeMap<NodeId, String>) -> Tls) -> (Network, Arc<Echo>) {
    let t = t(BTreeMap::from([(2, address.to_owned())]));
    let echo = Arc::<Echo>::default();
    let s = Settings::default();
    (Network::start(1, CLUSTER, [2], s, t, echo.clone()), echo)
}

async fn until(mut f: impl FnMut() -> bool) {
    let looks = async {
        while !f() {
            sleep(Duration::from_millis(5)).await;
        }
    };
    timeout(Duration::from_secs(20), looks).await.unwrap();
}

#[test]
fn nodes_of_one_authority_talk() {
    run(async {
        let ca = authority();
        let (address, _b, echo, _) = serve(&ca).await;
        let own = certificate(&ca, 1, false);
        let (a, _) = dial(&address, |to| tls(&own, &ca, to));
        until(|| a.is_connected(2) && a.message(2, b"hello")).await;
        let c = a.open(2).unwrap();
        let big = vec![5; LIMIT - 1];
        let (sent, got) = tokio::join!(c.send(&big), c.recv(LIMIT));
        sent.unwrap();
        assert!(got.unwrap().unwrap()[1..] == big);
        until(|| !echo.heard.lock().unwrap().is_empty()).await;
        assert_eq!(echo.heard.lock().unwrap()[0], (1, Bytes::from("hello")));
    });
}

#[test]
fn nobody_else_gets_in() {
    run(async {
        let ca = authority();
        let other = authority();
        let (address, _b, echo, mut ends) = serve(&ca).await;
        // The certificate, whom it trusts, and what each side says.
        let cases = [
            (
                certificate(&other, 1, false),
                "invalid peer certificate",
                "BadSignature",
            ),
            (
                certificate(&ca, 1, true),
                "invalid peer certificate",
                "xpired",
            ),
            (
                certificate(&ca, 3, false),
                "its certificate is not that of",
                "its certificate is not that of",
            ),
        ];
        for (own, here, detail) in cases {
            let (a, _) = dial(&address, |to| tls(&own, &ca, to));
            let end = timeout(Duration::from_secs(20), ends.recv()).await;
            let end = end.unwrap().unwrap();
            assert!(end.contains(here) && end.contains(detail), "{end}");
            until(|| a.why_not(2).is_some()).await;
            assert!(!a.is_connected(2));
            drop(a);
            while ends.try_recv().is_ok() {}
        }
        // Without TLS at all.
        let mut plain = TcpStream::connect(&address).await.unwrap();
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        plain.write_all(&[0; 100]).await.unwrap();
        let mut answer = Vec::new();
        let _ = plain.read_to_end(&mut answer).await;
        assert!(answer.len() < 10, "no more than an alert: {answer:?}");
        assert!(echo.begun.lock().unwrap().is_empty() && echo.heard.lock().unwrap().is_empty());
    });
}

#[test]
fn a_node_does_not_talk_to_an_impostor() {
    run(async {
        // The one that listens has a certificate of the authority, but another node's.
        let ca = authority();
        let (address, _b, _, _) = serve(&ca).await;
        let own = certificate(&ca, 1, false);
        let t = tls(&own, &ca, BTreeMap::from([(4, address)]));
        let s = Settings::default();
        let a = Network::start(1, CLUSTER, [4], s, t, Arc::<Echo>::default());
        until(|| a.why_not(4).is_some()).await;
        let why = a.why_not(4).unwrap();
        assert!(
            why.contains("NotValidForName") || why.contains("not valid for name"),
            "{why}"
        );
    });
}

#[test]
fn what_cannot_be_used_is_said() {
    let ca = authority();
    let (cert, key) = certificate(&ca, 1, false);
    let (_, another) = certificate(&ca, 1, false);
    let ca = ca.pem();
    let e = |c: &str, k: &str, a: &str| {
        let t = Tls::new(c.as_bytes(), k.as_bytes(), a.as_bytes(), BTreeMap::new());
        t.err().map(|e| e.to_string()).unwrap_or_default()
    };
    assert_eq!(e(&cert, &key, &ca), "");
    assert!(e(&cert, &another, &ca).starts_with("the node's certificate and key: "));
    assert!(e(&cert, "", &ca).starts_with("the node's key: "));
    assert!(e("", &key, &ca).starts_with("the node's certificate and key: "));
    assert!(e(&cert, &key, "").starts_with("the authority's certificate: "));
}

#[test]
fn a_node_without_an_address_is_not_reached() {
    run(async {
        let ca = authority();
        let own = certificate(&ca, 1, false);
        let t = tls(&own, &ca, BTreeMap::new());
        let s = Settings::default();
        let a = Network::start(1, CLUSTER, [2], s, t, Arc::<Echo>::default());
        until(|| a.why_not(2).is_some()).await;
        assert_eq!(a.why_not(2).unwrap(), "it has no address");
    });
}

#[test]
fn who_begins_no_handshake_is_not_waited_for() {
    let mut b = tokio::runtime::Builder::new_current_thread();
    let rt = b.enable_all().start_paused(true).build().unwrap();
    rt.block_on(async {
        let ca = authority();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        // One more than are heard at once: the last waits for the others' places.
        let mut silent = Vec::new();
        for _ in 0..257 {
            let addr = listener.local_addr().unwrap();
            let open = TcpStream::connect(addr).await.unwrap();
            silent.push((open, listener.accept().await.unwrap().0));
        }
        let t = tls(&certificate(&ca, 2, false), &ca, BTreeMap::new());
        let began = tokio::time::Instant::now();
        let mut waits = Vec::new();
        for (open, tcp) in silent {
            let t = t.clone();
            waits.push(tokio::spawn(async move {
                let _open = open;
                let e = t.accept(tcp).await.err().unwrap();
                assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
                began.elapsed().as_secs()
            }));
        }
        let mut took = BTreeMap::new();
        for w in waits {
            *took.entry(w.await.unwrap()).or_insert(0) += 1;
        }
        assert_eq!(took, BTreeMap::from([(2, 256), (4, 1)]));
        assert_eq!(t.fips(), cfg!(feature = "fips"));
    });
}
