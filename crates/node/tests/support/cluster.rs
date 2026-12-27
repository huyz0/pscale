//! A cluster file, its key and certificates, for nodes of this machine.

use std::fmt::Write;
use std::fs::{self, File};
use std::net::TcpListener;
use std::ops::Range;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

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

/// How many ports a process takes at once.
const BLOCK: u16 = 20;

/// Of 10,000 to 29,999, a port that this process alone tries while it runs: a node's is free while the node is
/// down. Not the system's own choice, which it would give to another then.
fn port() -> u16 {
    static MINE: Mutex<(Vec<File>, Range<u16>)> = Mutex::new((Vec::new(), 0..0));
    let (locked, ports) = &mut *MINE.lock().unwrap();
    if let Some(port) = ports.next() {
        return port;
    }
    let dir = std::env::temp_dir().join("pscale-test-ports");
    fs::create_dir_all(&dir).unwrap();
    let blocks = 20_000 / BLOCK;
    let first = (std::process::id() % u32::from(blocks)) as u16;
    let free = (first..blocks).chain(0..first).find_map(|block| {
        // The system unlocks it when the process ends, however it does.
        let file = File::create(dir.join(block.to_string())).ok()?;
        file.try_lock().ok().map(|()| (file, block))
    });
    let (file, block) = free.expect("a block of ports that no other process has");
    locked.push(file);
    *ports = 10_000 + block * BLOCK..10_000 + (block + 1) * BLOCK;
    ports.next().unwrap()
}

impl Files {
    /// For nodes `1..=n` in `dir`, all with a voter of group 1, at ports free just now.
    pub fn new(dir: PathBuf, n: u64) -> Files {
        fs::create_dir_all(&dir).unwrap();
        let mut p = CertificateParams::new([]).unwrap();
        p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(p, KeyPair::generate().unwrap()).unwrap();
        // Held together, so that no two are the same.
        let ports: Vec<_> = std::iter::repeat_with(port)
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
