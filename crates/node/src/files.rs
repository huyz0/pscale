//! The node's object store: where it is, and what the store needs to keep its files there.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use pscale_blob::{
    Blob, BlobError, BlobSettings, GcsConfig, Priority, S3Config, TokioTimer, Transport,
};
use pscale_bucket::store::{ObjectManifests, claim_key};
use pscale_cache::{BlockDevice, Cache, CacheSettings, FileDevice, PageLock, PageSettings};
use pscale_fold::{Shared, Storage};
use pscale_sst::zone::NoZones;
use pscale_store::FileSettings;
use pscale_txn::Layout;

use crate::keys::{MasterKey, random, sync};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// The one node there is.
const NODE: u64 = 1;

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
    /// Decoded blocks, in bytes of memory.
    pub memory: usize,
    /// Blocks as they are in the store, in bytes of the data directory's disk; 0 for none.
    pub disk: u64,
    /// Whether decoded blocks may be swapped out where the process may not lock memory.
    pub unlocked: bool,
}

impl Close {
    /// The least disk the cache can use: two of its regions.
    pub const DISK_MIN: u64 = 128 << 20;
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
pub(crate) async fn pin(data: &Path, objects: &Objects, files: &FileSettings) -> io::Result<()> {
    let blob = &files.shared.storage.blob;
    for bucket in files.layout.buckets() {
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
    let path = data.join("store");
    // Whole or not there.
    let new = path.with_extension("new");
    let mut f = File::create(&new)?;
    writeln!(f, "{}", objects.url)?;
    f.sync_all()?;
    fs::rename(&new, &path)?;
    sync(Some(data))
}

fn other(e: impl fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

/// What the store needs to keep its files in `objects`.
pub(crate) fn settings(
    data: &Path,
    key: &MasterKey,
    objects: &Objects,
    close: &Close,
    direct: bool,
) -> io::Result<FileSettings> {
    let timer = Arc::new(TokioTimer::new());
    let blob = Blob::new(
        Arc::clone(&objects.transport),
        timer,
        BlobSettings::default(),
        NODE,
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
    let meta = close.memory / 5;
    let cache = CacheSettings {
        ram_data_bytes: close.memory - meta,
        ram_meta_bytes: meta,
        pages: PageSettings {
            arena_bytes: close.memory + close.memory / 8,
            overflow_bytes: (close.memory / 16).max(16 << 20),
            lock: if close.unlocked {
                PageLock::AllowUnlocked
            } else {
                PageLock::Required
            },
        },
        ..CacheSettings::default()
    };
    let cache = Cache::new(blob.clone(), device, &cache).map_err(|e| {
        other(format!(
            "the cache: {e} (memory that may not be locked needs --unlocked-cache)"
        ))
    })?;
    Ok(FileSettings {
        shared: Shared {
            manifests: Arc::new(ObjectManifests::new(blob.clone())),
            storage: Storage {
                blob,
                cache,
                keys: Arc::new(key.files()),
            },
            mac: key.manifests().into(),
            node: NODE,
            settings: pscale_fold::Settings::default(),
            zones: NoZones,
            random: Arc::new(random),
        },
        layout: Layout::one(key.bucket()),
    })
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
}
