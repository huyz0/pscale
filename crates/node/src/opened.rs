//! What a node finds in its data directory and object store, and what it derives from its key.

use std::collections::BTreeMap;
use std::time::Duration;
use std::{fs, io};

use pscale_crypto::sha256;
use pscale_gateway::{Databases, Gateway, Searches};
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
/// `txn.snapshot_keep` on a server of several groups: a transaction reaches another group for the
/// first time this long after its snapshot, while memory allows (decision OQ-65).
const KEEP: Duration = Duration::from_secs(60);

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
        searches: Option<Searches>,
        settings: pscale_gateway::Settings,
    ) -> Gateway {
        let gateway = Gateway::among(
            groups,
            databases,
            SystemClock,
            BTreeMap::from([(self.user, self.verifier)]),
            self.secret,
            crate::keys::secure_random,
            settings,
        );
        match searches {
            Some(searches) => gateway.with_searches(searches),
            None => gateway,
        }
    }
}

/// What a node's data directory and object store gave.
pub(crate) struct Opened {
    pub(crate) disk: DirDisk,
    pub(crate) key: MasterKey,
    pub(crate) settings: pscale_store::Settings,
    /// Where each group's files are.
    pub(crate) files: BTreeMap<GroupId, FileSettings>,
    /// What keeps the search indexes there.
    pub(crate) searches: Option<Searches>,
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
        clocks(&mut settings, config)?;
        // Each group has its share.
        let memory = config.data_memory / groups.len().max(1);
        settings.txn.max_memory_bytes = memory;
        settings.txn.key_seed = crate::keys::random();
        let (mut files, mut searches) = (BTreeMap::new(), None);
        if let Some(o) = &config.objects {
            let_go_in_parts(&mut settings, memory);
            let node = config.cluster.as_ref().map_or(files::NODE, |c| c.node);
            let (of, keeps) = files::settings(config, &key, o, node, groups)?;
            (files, searches) = (of, Some(keeps));
            if !pinned {
                files::pin(&config.data, o, files.values()).await?;
            }
        }
        Ok(Opened {
            disk,
            key,
            settings,
            files,
            searches,
        })
    }
}

/// What is known of the nodes' clocks, and what the groups of a server of several keep for each other.
fn clocks(settings: &mut pscale_store::Settings, config: &Config) -> io::Result<()> {
    let file = config.cluster.as_ref().map(|c| &c.file);
    if let Some(d) = file.and_then(|f| f.max_offset) {
        settings.txn.max_offset = d;
    }
    if file.is_some_and(|f| f.groups.len() > 1) {
        settings.txn.several_groups = true;
        settings.txn.snapshot_keep = KEEP;
    }
    settings.clock_error = config.clock_error;
    let most = settings.txn.max_offset * 4 / 5;
    match config.clock_error {
        Some(e) if e > most => {
            let e = format!("--clock-error may be at most {most:?}, 80% of max_offset, not {e:?}");
            Err(io::Error::new(io::ErrorKind::InvalidInput, e))
        }
        _ => Ok(()),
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
    fn a_clock_that_may_be_too_wrong_is_refused() {
        let micros = Duration::from_micros;
        let told = |error: u64, file: Option<&str>| {
            let mut config = Config {
                clock_error: Some(micros(error)),
                ..Config::default()
            };
            config.cluster = file.map(|text| crate::Membership {
                file: ClusterFile::parse(text).unwrap(),
                node: 1,
                key: Default::default(),
                certificates: crate::Certificates {
                    own: String::new(),
                    key: String::new(),
                    authority: String::new(),
                },
                listen: None,
            });
            let mut s = pscale_store::Settings::default();
            clocks(&mut s, &config).map(|()| (s.clock_error, s.txn.max_offset, s.txn.snapshot_keep))
        };
        let one = "node 1 a:1 z\ngroup 1 1\nmax_offset 5000";
        let two = "node 1 a:1 z\ngroup 1 1\ngroup 2 1";
        let ok = |e, most, keep| (Some(micros(e)), micros(most), keep);
        assert_eq!(
            told(8_000, None).unwrap(),
            ok(8_000, 10_000, Duration::ZERO)
        );
        assert_eq!(
            told(4_000, Some(one)).unwrap(),
            ok(4_000, 5_000, Duration::ZERO)
        );
        assert_eq!(told(8_000, Some(two)).unwrap(), ok(8_000, 10_000, KEEP));
        for (error, file) in [(8_001, None), (4_001, Some(one)), (8_001, Some(two))] {
            let e = told(error, file).unwrap_err().to_string();
            assert!(e.starts_with("--clock-error may be at most"), "{e}");
        }
    }

    #[test]
    fn the_groups_of_a_node_share_its_memory() {
        let dir = std::env::temp_dir().join(format!("pscale-share-{}", std::process::id()));
        let config = Config {
            data: dir.clone(),
            direct: false,
            data_memory: 300 << 20,
            ..Config::default()
        };
        let rt = crate::runtime(Some(1)).unwrap();
        for groups in [&[1][..], &[1, 2, 5]] {
            let o = rt.block_on(Opened::open(&config, groups)).ok().unwrap();
            assert_eq!(o.settings.txn.max_memory_bytes, (300 << 20) / groups.len());
        }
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
