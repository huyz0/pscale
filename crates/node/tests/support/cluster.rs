//! A cluster file, its key and certificates, for nodes of this machine.

use std::fmt::Write;
use std::fs;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, Ordering};

use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};

/// The nodes' files, in a directory with each node's data.
pub struct Files {
    pub dir: PathBuf,
    /// The cluster file's text.
    #[allow(dead_code, reason = "some change it")]
    pub text: String,
    ca: CertifiedIssuer<'static, KeyPair>,
}

fn write(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

impl Files {
    /// For nodes `1..=n` in `dir`, all with a voter of group 1, at ports free just now.
    pub fn new(dir: PathBuf, n: u64) -> Files {
        fs::create_dir_all(&dir).unwrap();
        let mut p = CertificateParams::new([]).unwrap();
        p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(p, KeyPair::generate().unwrap()).unwrap();
        // Not the system's own choice: it would give one to another while its node is down. Held
        // together, so that no two are the same.
        static TRIED: AtomicU16 = AtomicU16::new(0);
        let first = 10_000 + (std::process::id() % 1_000) as u16 * 20;
        let ports: Vec<_> =
            std::iter::repeat_with(|| first + TRIED.fetch_add(1, Ordering::Relaxed))
                .filter_map(|port| TcpListener::bind(("127.0.0.1", port)).ok())
                .take(n as usize)
                .collect();
        let mut text = String::new();
        let mut group = "group 1".to_string();
        for (i, l) in (1..).zip(&ports) {
            let _ = writeln!(text, "node {i} {} zone-{i}", l.local_addr().unwrap());
            let _ = write!(group, " {i}");
        }
        text += &group;
        write(&dir.join("cluster"), text.as_bytes());
        write(&dir.join("key"), &[7; 32]);
        write(&dir.join("ca"), ca.pem().as_bytes());
        let files = Files { dir, text, ca };
        (1..=n).for_each(|i| files.certify(i, i));
        files
    }

    /// Gives node `file` a certificate that says it is `named`.
    pub fn certify(&self, file: u64, named: u64) {
        let name = format!("node-{named}.pscale.internal");
        let p = CertificateParams::new([name]).unwrap();
        let key = KeyPair::generate().unwrap();
        let cert = p.signed_by(&key, &self.ca).unwrap();
        write(&self.path(&format!("cert{file}")), cert.pem().as_bytes());
        write(
            &self.path(&format!("key{file}")),
            key.serialize_pem().as_bytes(),
        );
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Where node `n` keeps its data.
    pub fn data(&self, n: u64) -> PathBuf {
        self.path(&format!("data{n}"))
    }

    /// The options of node `n`.
    pub fn options(&self, n: u64) -> Vec<String> {
        let of = |option: &str, file: &str| format!("--{option}={}", self.path(file).display());
        vec![
            of("cluster", "cluster"),
            format!("--node={n}"),
            of("cluster-key", "key"),
            of("peer-cert", &format!("cert{n}")),
            of("peer-key", &format!("key{n}")),
            of("peer-ca", "ca"),
        ]
    }
}
