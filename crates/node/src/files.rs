//! The node's object store: where it is, and what the store needs to keep its files there.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use pscale_blob::{
    Blob, BlobError, BlobSettings, GcsConfig, Priority, S3Config, TokioTimer, Transport,
};
use pscale_bucket::store::{ObjectManifests, claim_key};
use pscale_cache::{BlockDevice, Cache, CacheSettings, FileDevice, PageLock, PageSettings};
use pscale_fold::{BoxFuture, Shared, Storage};
use pscale_gateway::{Definitions, Searches};
use pscale_search::{Limits, Service, Tasks};
use pscale_sst::zone::NoZones;
use pscale_store::FileSettings;
use pscale_txlog::GroupId;
use pscale_txn::Layout;
use tokio::runtime::Handle;

use crate::Config;
use crate::keys::{MasterKey, random, replace};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// The node that is the only one.
pub(crate) const NODE: u64 = 1;

/// An object store.
#[derive(Clone)]
pub struct Objects {
    /// Its name, as `--store` has it.
    pub url: String,
    /// The way to it.
    pub transport: Arc<dyn Transport>,
}

impl fmt::Debug for Objects {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Objects").field(&self.url).finish()
    }
}

impl Objects {
    /// The store that `url` names: `s3://bucket` or `gs://bucket`. `env` looks up the variables
    /// that its own tools read, and `read` a file.
    pub fn connect(
        url: &str,
        env: impl Fn(&str) -> Option<String>,
        read: impl Fn(&str) -> io::Result<String>,
    ) -> Result<Self, String> {
        let env = |name: &str| env(name).filter(|v| !v.is_empty());
        let refused = |e: pscale_blob::BlobError| format!("--store {url}: {e}");
        let transport: Arc<dyn Transport> = match url.split_once("://") {
            Some(("s3", bucket)) if is_name(bucket) => {
                let endpoint = env("AWS_ENDPOINT_URL_S3").or_else(|| env("AWS_ENDPOINT_URL"));
                let config = S3Config {
                    bucket: bucket.into(),
                    region: env("AWS_REGION")
                        .or_else(|| env("AWS_DEFAULT_REGION"))
                        .unwrap_or_else(|| "us-east-1".into()),
                    allow_http: endpoint.as_ref().is_some_and(|e| e.starts_with("http://")),
                    endpoint,
                    access_key_id: env("AWS_ACCESS_KEY_ID"),
                    secret_access_key: env("AWS_SECRET_ACCESS_KEY"),
                    connect_timeout: CONNECT_TIMEOUT,
                };
                Arc::new(config.connect().map_err(refused)?)
            }
            Some(("gs", bucket)) if is_name(bucket) => {
                let base_url = env("STORAGE_EMULATOR_HOST");
                let key = env("GOOGLE_APPLICATION_CREDENTIALS").filter(|_| base_url.is_none());
                let key = key.map(|f| read(&f).map_err(|e| format!("{f}: {e}")));
                let config = GcsConfig {
                    bucket: bucket.into(),
                    anonymous: base_url.is_some(),
                    base_url,
                    service_account_key: key.transpose()?,
                    connect_timeout: CONNECT_TIMEOUT,
                };
                Arc::new(config.connect().map_err(refused)?)
            }
            _ => {
                return Err(format!(
                    "--store needs s3://BUCKET or gs://BUCKET, not \"{url}\""
                ));
            }
        };
        Ok(Objects {
            url: url.into(),
            transport,
        })
    }
}

fn is_name(bucket: &str) -> bool {
    !bucket.is_empty() && !bucket.contains('/')
}

/// How much of the files a node keeps close.
#[derive(Clone, Debug)]
pub struct Close {
    /// Decoded blocks, in bytes of memory. Open search indexes take half as much more at most.
    pub memory: usize,
    /// Blocks as they are in the store, in bytes of the data directory's disk; 0 for none.
    pub disk: u64,
    /// Whether decoded blocks may be swapped out where the process may not lock memory.
    pub unlocked: bool,
}

impl Close {
    /// The least disk the cache can use: two of its regions.
    pub const DISK_MIN: u64 = 128 << 20;

    /// What open search indexes may take beside it.
    fn search(&self) -> usize {
        self.memory / 2
    }

    /// The cache's shares of the memory: a fifth for what finds blocks, the rest for blocks.
    fn cache(&self) -> CacheSettings {
        let meta = self.memory / 5;
        CacheSettings {
            ram_data_bytes: self.memory - meta,
            ram_meta_bytes: meta,
            pages: PageSettings {
                arena_bytes: self.memory + self.memory / 8,
                overflow_bytes: (self.memory / 16).max(16 << 20),
                span_bytes: self.search(),
                lock: if self.unlocked {
                    PageLock::AllowUnlocked
                } else {
                    PageLock::Required
                },
            },
            ..CacheSettings::default()
        }
    }
}

impl Default for Close {
    fn default() -> Self {
        Close {
            memory: 1 << 30,
            disk: 0,
            unlocked: false,
        }
    }
}

/// Refuses a store other than the one the directory's log goes with: what was folded out of the
/// log is in that one alone. False if the directory names none yet.
pub(crate) fn is_pinned(data: &Path, objects: Option<&Objects>) -> io::Result<bool> {
    let path = data.join("store");
    let was = match fs::read_to_string(&path) {
        Ok(s) => Some(s),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", path.display()))),
    };
    match (was.as_deref().map(str::trim_end), objects) {
        (None, _) => Ok(false),
        (Some(was), Some(o)) if was == o.url => Ok(true),
        (Some(was), _) => {
            let e = format!(
                "{} has rows in {was}: it needs --store {was}",
                data.display()
            );
            Err(io::Error::new(io::ErrorKind::InvalidInput, e))
        }
    }
}

/// Writes the store's name in the directory, before anything can be folded, once an object could
/// be written there: a name mistyped must not stay.
pub(crate) async fn pin(
    data: &Path,
    objects: &Objects,
    files: impl Iterator<Item = &FileSettings>,
) -> io::Result<()> {
    let all = files.flat_map(|f| f.layout.buckets().map(move |b| (&f.shared.storage.blob, b)));
    for (blob, bucket) in all {
        let body = Bytes::from_static(b"pscale");
        match blob
            .put_if_absent(&claim_key(bucket), body, Priority::Foreground)
            .await
        {
            // The last start got no further than this.
            Ok(_) | Err(BlobError::PreconditionFailed) => {}
            Err(e) => return Err(other(format!("--store {}: {e}", objects.url))),
        }
    }
    let name = format!("{}\n", objects.url);
    replace(&data.join("store"), name.as_bytes(), 0o644)
}

fn other(e: impl fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

/// Runs what search indexes wait for on the node's threads.
struct Runtime(Handle);

impl Tasks for Runtime {
    fn run(&self, task: BoxFuture<'static, ()>) {
        drop(self.0.spawn(task));
    }
}

/// How search indexes share the memory that `close` gives them: one database's may take all of it.
fn search(close: &Close) -> pscale_search::service::Settings {
    let all = pscale_search::service::Settings::default();
    let memory = all.memory.min(close.search());
    let part = |of: usize| of.min(memory / 4);
    let pages = all.pages.map(|p| Limits {
        bytes: part(p.bytes),
        ..p
    });
    pscale_search::service::Settings {
        memory,
        pages,
        tap: part(all.tap),
        build: part(all.build),
        ..all
    }
}

/// What the store needs to keep the files of each of `groups` in `objects`, and what keeps the
/// search indexes there. Within the node's runtime.
pub(crate) fn settings(
    config: &Config,
    key: &MasterKey,
    objects: &Objects,
    node: u64,
    groups: &[GroupId],
) -> io::Result<(BTreeMap<GroupId, FileSettings>, Searches)> {
    let (data, close, direct) = (&config.data, &config.cache, config.direct);
    let timer = Arc::new(TokioTimer::new());
    let blob = Blob::new(
        Arc::clone(&objects.transport),
        timer,
        BlobSettings::default(),
        node,
    );
    let device = |size| -> io::Result<Arc<dyn BlockDevice>> {
        let path = data.join("cache");
        Ok(Arc::new(if direct {
            FileDevice::open_direct(&path, size)?
        } else {
            FileDevice::open(&path, size)?
        }))
    };
    let device = (close.disk > 0).then(|| device(close.disk)).transpose()?;
    let cache = close.cache();
    let cache = Cache::new(blob.clone(), device, &cache).map_err(|e| {
        other(format!(
            "the cache: {e} (memory that may not be locked needs --unlocked-cache)"
        ))
    })?;
    let (keys, mac) = (Arc::new(key.files()), Arc::new(key.manifests()));
    let tasks: Arc<dyn Tasks> = Arc::new(Runtime(Handle::current()));
    let service = Service::new(
        cache.clone(),
        keys.clone(),
        Arc::clone(&mac),
        Arc::clone(&tasks),
        Arc::new(Definitions),
        search(close),
    );
    // The other half of the cores is for sessions, however many indexes are asked for at once.
    let opens = Handle::current().metrics().num_workers() / 2;
    let searches = Searches::new(service, tasks, opens);
    let service = searches.service.clone();
    let shared = Shared {
        manifests: Arc::new(ObjectManifests::new(blob.clone())),
        storage: Storage { blob, cache, keys },
        mac,
        node,
        settings: pscale_fold::Settings::default(),
        zones: NoZones,
        random: Arc::new(random),
        indexes: Some(Arc::new(move |bucket| service.indexes(bucket))),
    };
    let of = |&g| FileSettings {
        shared: shared.clone(),
        layout: Layout::one(key.bucket(g)),
    };
    Ok((groups.iter().map(|g| (*g, of(g))).collect(), searches))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connect(url: &str, vars: &[(&str, &str)]) -> Result<Objects, String> {
        let env = |name: &str| {
            let found = vars.iter().find(|(n, _)| *n == name);
            found.map(|(_, v)| v.to_string())
        };
        let read = |file: &str| Err(io::Error::other(format!("no {file} here")));
        Objects::connect(url, env, read)
    }

    #[test]
    fn a_store_is_a_scheme_and_a_bucket() {
        for (url, vars) in [
            ("s3://rows", &[][..]),
            (
                "s3://rows",
                &[
                    ("AWS_ENDPOINT_URL", "http://127.0.0.1:1"),
                    ("AWS_ACCESS_KEY_ID", "hidden"),
                    ("AWS_SECRET_ACCESS_KEY", "hidden"),
                ],
            ),
            (
                "gs://rows",
                &[("STORAGE_EMULATOR_HOST", "http://127.0.0.1:1")],
            ),
            // Set but empty is not set.
            ("gs://rows", &[("GOOGLE_APPLICATION_CREDENTIALS", "")]),
        ] {
            let shown = format!("{:?}", connect(url, vars).unwrap());
            assert_eq!(shown, format!("Objects({url:?})"));
        }
        for url in ["rows", "s3://", "gs://", "s3://rows/part", "az://rows"] {
            let e = connect(url, &[]).unwrap_err();
            assert!(e.contains(&format!("not \"{url}\"")), "{e}");
        }
        let vars = [("GOOGLE_APPLICATION_CREDENTIALS", "/key.json")];
        let e = connect("gs://rows", &vars).unwrap_err();
        assert_eq!(e, "/key.json: no /key.json here");
    }
    fn dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("pscale-files-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn search_indexes_share_half_as_much_as_blocks_have() {
        let of = |memory| {
            let close = Close {
                memory,
                disk: 0,
                unlocked: true,
            };
            let s = search(&close);
            (s.memory, s.pages.unwrap().bytes, s.tap, s.build)
        };
        let small = 4 << 20;
        assert_eq!(of(2 * small), (small, small / 4, small / 4, small / 4));
        // With much of it each takes no more than it does by itself.
        let own = pscale_search::service::Settings::default();
        let pages = own.pages.unwrap().bytes;
        assert_eq!(of(1 << 40), (own.memory, pages, own.tap, own.build));
    }

    #[test]
    fn a_directory_goes_with_the_store_it_names() {
        let dir = dir("pinned");
        let rows = connect("s3://rows", &[]).unwrap();
        assert!(!is_pinned(&dir, Some(&rows)).unwrap() && !is_pinned(&dir, None).unwrap());
        fs::write(dir.join("store"), "s3://rows\n").unwrap();
        assert!(is_pinned(&dir, Some(&rows)).unwrap());
        let other = connect("s3://others", &[]).unwrap();
        for objects in [None, Some(&other)] {
            let e = is_pinned(&dir, objects).unwrap_err().to_string();
            assert!(e.ends_with("has rows in s3://rows: it needs --store s3://rows"));
        }
        // A name that cannot be read is no missing one.
        fs::remove_file(dir.join("store")).unwrap();
        fs::create_dir(dir.join("store")).unwrap();
        assert!(is_pinned(&dir, Some(&rows)).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_cache_has_the_memory_it_is_given() {
        let of = |memory| {
            let close = Close {
                memory,
                ..Close::default()
            };
            let c = close.cache();
            let pages = (c.pages.arena_bytes, c.pages.overflow_bytes);
            ((c.ram_data_bytes, c.ram_meta_bytes), pages)
        };
        const M: usize = 1 << 20;
        assert_eq!(of(80 * M), ((64 * M, 16 * M), (90 * M, 16 * M)));
        assert_eq!(of(640 * M), ((512 * M, 128 * M), (720 * M, 40 * M)));
    }

    /// The disk keeps blocks only if it is asked to; each key and each group has a bucket of its own.
    #[tokio::test]
    async fn the_disk_is_used_if_asked_for() {
        let rows = connect("s3://rows", &[]).unwrap();
        let mut buckets = Vec::new();
        for disk in [0, Close::DISK_MIN] {
            let dir = dir(&format!("disk-{disk}"));
            let key = MasterKey::load(&dir, &dir.join("log")).unwrap();
            let config = Config {
                data: dir.clone(),
                cache: Close {
                    memory: 32 << 20,
                    disk,
                    unlocked: true,
                },
                direct: false,
                ..Config::default()
            };
            let (s, searches) = settings(&config, &key, &rows, 1, &[1, 2]).unwrap();
            let size = fs::metadata(dir.join("cache")).map(|m| m.len());
            assert_eq!(size.ok(), (disk > 0).then_some(disk));
            buckets.extend(s.values().flat_map(|f| f.layout.buckets()));
            drop((s, searches));
            fs::remove_dir_all(dir).unwrap();
        }
        assert_eq!(buckets.len(), 4);
        buckets.sort_unstable();
        buckets.dedup();
        assert_eq!(buckets.len(), 4);
    }
}
