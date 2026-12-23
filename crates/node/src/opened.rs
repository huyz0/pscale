//! What a node finds in its data directory and object store, and what it derives from its key.

use std::collections::BTreeMap;
use std::fs;

use pscale_crypto::sha256;
use pscale_gateway::{Databases, Gateway};
use pscale_logstore::DirDisk;
use pscale_store::{FileSettings, Store};
use pscale_txlog::GroupId;
use pscale_wire::scram::Verifier;

use crate::clock::SystemClock;
use crate::files;
use crate::keys::{MasterKey, sync, sync_above};
use crate::{ClusterFile, Config, Error, Objects};

/// Postgres's `scram_iterations`.
const ITERATIONS: u32 = 4096;

/// What a gateway needs to know who a client is.
pub(crate) struct Secrets {
    user: String,
    verifier: Verifier,
    secret: [u8; 32],
}

impl Secrets {
    /// The same on every node that has the same key.
    pub(crate) fn of(config: &Config, key: &MasterKey) -> Secrets {
        let salt = key.secret(b"scram salt", config.user.as_bytes());
        Secrets {
            user: config.user.clone(),
            verifier: Verifier::from_password(&config.password, &salt[..16], ITERATIONS),
            secret: key.secret(b"scram", b"mock"),
        }
    }

    pub(crate) fn gateway(
        self,
        groups: BTreeMap<GroupId, Store>,
        databases: Databases,
        settings: pscale_gateway::Settings,
    ) -> Gateway {
        Gateway::among(
            groups,
            databases,
            SystemClock,
            BTreeMap::from([(self.user, self.verifier)]),
            self.secret,
            crate::keys::secure_random,
            settings,
        )
    }
}

/// What a node's data directory and object store gave.
pub(crate) struct Opened {
    pub(crate) disk: DirDisk,
    pub(crate) key: MasterKey,
    pub(crate) settings: pscale_store::Settings,
    /// Where each group's files are.
    pub(crate) files: BTreeMap<GroupId, FileSettings>,
}

impl Opened {
    pub(crate) async fn open(config: &Config, groups: &[GroupId]) -> Result<Opened, Error> {
        let log = config.data.join("log");
        fs::create_dir_all(&config.data)?;
        let key = match &config.cluster {
            Some(c) => MasterKey::of_cluster(&config.data, &log, c)?,
            None => MasterKey::load(&config.data, &log)?,
        };
        let pinned = files::is_pinned(&config.data, config.objects.as_ref())?;
        let disk = if config.direct {
            DirDisk::open_direct(&log)?
        } else {
            DirDisk::open_buffered(&log)?
        };
        sync(Some(&config.data))?;
        sync_above(&config.data)?;
        let mut settings = pscale_store::Settings::default();
        // Each group has its share.
        let memory = config.data_memory / groups.len().max(1);
        settings.txn.max_memory_bytes = memory;
        settings.txn.key_seed = crate::keys::random();
        let mut files = BTreeMap::new();
        if let Some(o) = &config.objects {
            let_go_in_parts(&mut settings, memory);
            let node = config.cluster.as_ref().map_or(files::NODE, |c| c.node);
            files = files::settings(config, &key, o, node, groups)?;
            if !pinned {
                files::pin(&config.data, o, files.values()).await?;
            }
        }
        Ok(Opened {
            disk,
            key,
            settings,
            files,
        })
    }
}

/// What only nodes with the same key, the same cluster file and the same object store can say. One
/// that keeps its rows elsewhere could not go on from what the others wrote.
pub(crate) fn proof(key: &MasterKey, file: &ClusterFile, objects: Option<&Objects>) -> [u8; 32] {
    let url = objects.map_or("none", |o| &o.url);
    let same = format!("{}store {url}\n", file.meaning());
    key.secret(b"cluster", &sha256(same.as_bytes()))
}

/// Memory of `held` bytes is let go in parts: what waits to be written is a part of what may be
/// held.
fn let_go_in_parts(settings: &mut pscale_store::Settings, held: usize) {
    let memory = &mut settings.txn;
    memory.memtable_max_bytes = held;
    memory.fold_bytes = memory.fold_bytes.min(held / 4);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nodes_with_other_keys_files_or_stores_prove_other_things() {
        let dir = std::env::temp_dir().join(format!("pscale-proof-{}", std::process::id()));
        let key = |name: &str| {
            let dir = dir.join(name);
            fs::create_dir_all(&dir).unwrap();
            MasterKey::load(&dir, &dir.join("log")).unwrap()
        };
        let (a, b) = (key("a"), key("b"));
        assert_ne!(a.cluster(), b.cluster(), "they would share config records");
        let file = |zone| ClusterFile::parse(&format!("node 1 a:1 {zone}\ngroup 1 1")).unwrap();
        let store = |url| Objects::connect(url, |_| None, |_| Ok(String::new())).unwrap();
        let (rows, others) = (store("s3://rows"), store("s3://others"));
        let all = [
            proof(&a, &file("x"), None),
            proof(&b, &file("x"), None),
            proof(&a, &file("y"), None),
            proof(&a, &file("x"), Some(&rows)),
            proof(&a, &file("x"), Some(&others)),
        ];
        assert_eq!(all[3], proof(&a, &file("x"), Some(&rows)));
        assert_eq!(std::collections::BTreeSet::from(all).len(), 5);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_fold_takes_a_quarter_of_the_memory_at_most() {
        let most = pscale_store::Settings::default().txn.fold_bytes;
        for (held, fold) in [(400, 100), (4 * most, most), (8 * most, most)] {
            let mut settings = pscale_store::Settings::default();
            let_go_in_parts(&mut settings, held);
            let memory = settings.txn;
            assert_eq!((memory.memtable_max_bytes, memory.fold_bytes), (held, fold));
        }
    }
}
