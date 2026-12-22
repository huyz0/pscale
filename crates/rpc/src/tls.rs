//! TCP under mutual TLS 1.3: each side shows a certificate of the cluster's authority that names
//! the node it is.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use rustls::client::Resumption;
use rustls::server::{NoServerSessionStorage, WebPkiClientVerifier};
use rustls::{ClientConfig, RootCertStore, ServerConfig, version::TLS13};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use tokio::net::{TcpStream, lookup_host};
use tokio::sync::Semaphore;
use tokio::time::timeout;
use tokio_rustls::{TlsAcceptor, TlsConnector};

use crate::network::{Accepted, Dial, NodeId, Stream};

/// A certificate, its key or the authority's certificate cannot be used.
#[derive(Debug)]
pub struct TlsError(String);

impl fmt::Display for TlsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TlsError {}

fn error(what: &str, e: impl fmt::Display) -> TlsError {
    TlsError(format!("{what}: {e}"))
}

/// The name a node's certificate has among its alternative names (DNS).
fn name_of(node: NodeId) -> io::Result<ServerName<'static>> {
    ServerName::try_from(format!("node-{node}.pscale.internal")).map_err(io::Error::other)
}

/// Both ends of this node's connections, and where its peers are.
#[derive(Clone)]
pub struct Tls {
    connector: TlsConnector,
    acceptor: TlsAcceptor,
    /// Handshakes under way that others began.
    handshakes: Arc<Semaphore>,
    /// `host:port` of each node, looked up at each attempt.
    addresses: Arc<BTreeMap<NodeId, String>>,
}

/// Anyone who reaches the port may begin one, and no more than this is held for all of them.
const HANDSHAKES: usize = 256;
const HANDSHAKE: Duration = Duration::from_secs(10);

impl Tls {
    /// Whether both ends run on a FIPS module in its approved mode (OQ-42).
    pub fn fips(&self) -> bool {
        self.connector.config().fips() && self.acceptor.config().fips()
    }

    /// From PEM: this node's certificate (with those between it and the authority), its key, and
    /// the authority's certificate. The node's certificate names it `node-<id>.pscale.internal`.
    pub fn new(
        certificate: &[u8],
        key: &[u8],
        authority: &[u8],
        addresses: BTreeMap<NodeId, String>,
    ) -> Result<Self, TlsError> {
        let chain = |pem, what| {
            let all: Result<Vec<_>, _> = CertificateDer::pem_slice_iter(pem).collect();
            all.map_err(|e| error(what, e))
        };
        let mine = chain(certificate, "the node's certificate")?;
        let key = PrivateKeyDer::from_pem_slice(key).map_err(|e| error("the node's key", e))?;
        let what = "the authority's certificate";
        let mut roots = RootCertStore::empty();
        for c in chain(authority, what)? {
            roots.add(c).map_err(|e| error(what, e))?;
        }
        let roots = Arc::new(roots);
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let clients =
            WebPkiClientVerifier::builder_with_provider(Arc::clone(&roots), Arc::clone(&provider))
                .build()
                .map_err(|e| error(what, e))?;
        let pair = "the node's certificate and key";
        let mut server = ServerConfig::builder_with_provider(Arc::clone(&provider))
            .with_protocol_versions(&[&TLS13])
            .map_err(|e| error("TLS 1.3", e))?
            .with_client_cert_verifier(clients)
            .with_single_cert(mine.clone(), key.clone_key())
            .map_err(|e| error(pair, e))?;
        // A resumed session shows no certificate again: one that has expired since would get in.
        server.session_storage = Arc::new(NoServerSessionStorage {});
        server.send_tls13_tickets = 0;
        let mut client = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&TLS13])
            .map_err(|e| error("TLS 1.3", e))?
            .with_root_certificates(roots)
            .with_client_auth_cert(mine, key)
            .map_err(|e| error(pair, e))?;
        client.resumption = Resumption::disabled();
        Ok(Self {
            handshakes: Arc::new(Semaphore::new(HANDSHAKES)),
            connector: Arc::new(client).into(),
            acceptor: Arc::new(server).into(),
            addresses: Arc::new(addresses),
        })
    }

    /// The handshake on a connection that a peer opened. It fails for one without a valid
    /// certificate of the authority, for one that takes longer than 2 s, and for one that waits
    /// 10 s behind 256 others.
    pub async fn accept(&self, tcp: TcpStream) -> io::Result<Accepted> {
        tcp.set_nodelay(true)?;
        let shake = async {
            let _one = self.handshakes.acquire().await;
            // Strangers who say nothing give their places back soon.
            timeout(HANDSHAKE / 5, self.acceptor.accept(tcp)).await?
        };
        let stream = timeout(HANDSHAKE, shake).await??;
        let certs = stream.get_ref().1.peer_certificates();
        let cert = certs
            .and_then(|c| c.first())
            .map(|c| c.clone().into_owned());
        let proves = move |node| {
            let cert = cert.as_ref();
            let cert = cert.and_then(|c| webpki::EndEntityCert::try_from(c).ok());
            let name = name_of(node).ok();
            cert.zip(name)
                .is_some_and(|(c, name)| c.verify_is_valid_for_subject_name(&name).is_ok())
        };
        Ok(Accepted {
            stream: Box::new(stream),
            proves: Box::new(proves),
        })
    }
}

impl Dial for Tls {
    fn dial(
        &self,
        to: NodeId,
    ) -> Pin<Box<dyn Future<Output = io::Result<Box<dyn Stream>>> + Send + '_>> {
        Box::pin(async move {
            let unknown = || io::Error::new(io::ErrorKind::NotFound, "it has no address");
            let address = self.addresses.get(&to).ok_or_else(unknown)?;
            let all: Vec<SocketAddr> = lookup_host(address).await?.collect();
            let tcp = TcpStream::connect(&all[..]).await?;
            tcp.set_nodelay(true)?;
            let stream = self.connector.connect(name_of(to)?, tcp).await?;
            Ok(Box::new(stream) as Box<dyn Stream>)
        })
    }
}

#[cfg(test)]
mod tests {
    use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
    use rustls::HandshakeKind;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

    use super::*;

    /// With tickets, a certificate would be looked at once and count for ever.
    #[test]
    fn every_connection_shows_its_certificate() {
        let mut p = CertificateParams::new([]).unwrap();
        p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(p, KeyPair::generate().unwrap()).unwrap();
        let node = |n: u64| {
            let p = CertificateParams::new([format!("node-{n}.pscale.internal")]).unwrap();
            let key = KeyPair::generate().unwrap();
            let cert = p.signed_by(&key, &ca).unwrap().pem();
            let (key, ca) = (key.serialize_pem(), ca.pem());
            Tls::new(
                cert.as_bytes(),
                key.as_bytes(),
                ca.as_bytes(),
                BTreeMap::new(),
            )
            .unwrap()
        };
        let (client, server) = (node(1), node(2));
        let mut rt = tokio::runtime::Builder::new_current_thread();
        rt.enable_all().build().unwrap().block_on(async {
            for _ in 0..3 {
                let (a, b) = duplex(1 << 16);
                let name = name_of(2).unwrap();
                let (c, s) =
                    tokio::join!(client.connector.connect(name, a), server.acceptor.accept(b));
                let (mut c, mut s) = (c.unwrap(), s.unwrap());
                // A ticket would come with the first bytes.
                s.write_all(b"x").await.unwrap();
                s.flush().await.unwrap();
                c.read_u8().await.unwrap();
                assert_eq!(s.get_ref().1.handshake_kind(), Some(HandshakeKind::Full));
            }
        });
    }
}
