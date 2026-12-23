//! The leader of a one-voter group over the real log, for the benches: production ciphers, a disk
//! that keeps nothing.

use std::time::Duration;

use std::collections::BTreeMap;
use std::hint::black_box;

use pscale_crypto::Key;
use pscale_crypto::module::ModuleAead;
use pscale_raft::{Config, Index, Membership, NodeId, Role, Term};
use pscale_sim::{Entropy, LogDisk};
use pscale_txlog::{
    Applied, Batch, Ciphers, ConfigRequest, Dropped, GroupId, Host, Node, SealError, Settings,
};
use pscale_txn::Replica;

pub(crate) use crate::DB;
/// With the database that outcomes are logged under.
const DBS: [u64; 2] = [0, DB];

/// The production key source: each database's DEK, ciphers whose nonces the module chooses.
pub struct Prod {
    deks: BTreeMap<u64, Key>,
}

impl Prod {
    fn new() -> Self {
        let deks = DBS
            .iter()
            .map(|&db| (db, Key::from_bytes([db as u8; 32])))
            .collect();
        Self { deks }
    }
}

impl Ciphers for Prod {
    type Aead = ModuleAead;
    fn dek(&self, db: u64) -> Option<Key> {
        self.deks.get(&db).cloned()
    }
    fn revoked(&self, _: u64) -> bool {
        false
    }
    fn aead(&mut self, key: &Key) -> ModuleAead {
        ModuleAead::new(key)
    }
}

/// A disk that takes writes and keeps nothing: the bench measures the node's work, not a
/// simulated disk's copies (a real one is a `pwrite` of the buffer under direct I/O).
#[derive(Default)]
pub struct NullDisk {
    files: Vec<u64>,
    bytes: u64,
}

impl LogDisk for NullDisk {
    fn list(&mut self) -> std::io::Result<Vec<u64>> {
        Ok(self.files.clone())
    }
    fn create(&mut self, file: u64) -> std::io::Result<()> {
        self.files.push(file);
        Ok(())
    }
    fn write_at(&mut self, _: u64, _: u64, data: &[u8]) -> std::io::Result<()> {
        self.bytes += black_box(data).len() as u64;
        Ok(())
    }
    fn sync(&mut self, _: u64) -> std::io::Result<()> {
        Ok(())
    }
    fn read_all(&mut self, _: u64, out: &mut Vec<u8>) -> std::io::Result<()> {
        out.clear();
        Ok(())
    }
    fn remove(&mut self, file: u64) -> std::io::Result<()> {
        self.files.retain(|&f| f != file);
        Ok(())
    }
}

/// A runtime that drops sends; a flush is durable when asked.
#[derive(Default)]
pub struct Sink {
    sync: bool,
}

impl Host for Sink {
    fn send(&mut self, _: NodeId, batch: Batch) {
        black_box(batch);
    }
    fn sync(&mut self) {
        self.sync = true;
    }
    fn reset(&mut self, _: GroupId) {}
    fn apply(&mut self, a: Applied<'_>) {
        black_box(a.data);
    }
    fn proposed(&mut self, _: GroupId, _: u64, _: Term, _: Index) {}
    fn dropped(&mut self, _: GroupId, _: u64, why: Dropped) {
        panic!("dropped: {why:?}");
    }
    fn config(&mut self, _: ConfigRequest) {}
    fn fault(&mut self, _: GroupId, _: Index, err: SealError) {
        panic!("fault: {err:?}");
    }
    fn change_refused(&mut self, _: GroupId, why: pscale_raft::ProposeError) {
        panic!("change refused: {why:?}");
    }
    fn parked(&mut self, _: GroupId, _: Index, db: u64) {
        panic!("parked: {db}");
    }
}

pub struct Leader {
    pub node: Node<NullDisk, Prod>,
    pub sink: Sink,
    pub replica: Replica,
}

impl Leader {
    /// The only voter of `group`, serving.
    pub fn of(group: GroupId) -> Self {
        // A benchmark goes through hours: nobody is to be given up in them.
        let settings = pscale_txn::Settings {
            participant_timeout: Duration::MAX,
            ..Default::default()
        };
        let mut s = Settings::new();
        s.raft = Config::new(1, group);
        s.store.file_bytes = 8 << 20;
        let mut node = Node::open(1, NullDisk::default(), Prod::new(), s, Entropy::new(1)).unwrap();
        node.create_group(
            group,
            Membership::new([1]),
            0,
            Some(pscale_blob::Version::new("1")),
        );
        let mut l = Self {
            node,
            sink: Sink::default(),
            replica: Replica::new(settings, group),
        };
        for _ in 0..1_100 {
            let mut h = l.replica.host(&mut l.sink);
            l.node.tick(&mut h);
            l.drain();
        }
        assert_eq!(l.node.raft(group).unwrap().role(), Role::Leader);
        assert!(l.replica.engine().is_some(), "serving");
        l
    }

    pub fn drain(&mut self) {
        while std::mem::take(&mut self.sink.sync) {
            let mut h = self.replica.host(&mut self.sink);
            self.node.synced(&mut h).unwrap();
        }
        self.replica.observe(&self.node);
    }
}
