//! How a node runs, and why it does not.

use std::path::PathBuf;
use std::time::Duration;
use std::{fmt, io};

use pscale_store::StoreError;
use pscale_wire::PgError;

use crate::cluster::ClusterFile;
use crate::files::{Close, Objects};

/// A node's certificate for its peers, all in PEM.
#[derive(Clone)]
pub struct Certificates {
    /// Its own, which names it `node-<id>.pscale.internal`.
    pub own: String,
    /// The key of that.
    pub key: String,
    /// The certificate of the authority that signs those of all nodes.
    pub authority: String,
}

/// A node's part in a server of several.
#[derive(Clone)]
pub struct Membership {
    /// The cluster file, the same on every node.
    pub file: ClusterFile,
    /// Which of its nodes this is.
    pub node: u64,
    /// Where the cluster's key is, the same on every node.
    pub key: PathBuf,
    /// What it shows its peers.
    pub certificates: Certificates,
    /// Where it listens for them, if not at its address in the file.
    pub listen: Option<String>,
}

/// How a node runs.
#[derive(Clone)]
pub struct Config {
    /// Where it keeps its files.
    pub data: PathBuf,
    /// The address and port it listens on; port 0 takes a free one.
    pub listen: String,
    /// The role clients log in as.
    pub user: String,
    /// Its password.
    pub password: String,
    /// A database made if missing.
    pub database: String,
    /// Threads that run statements; one per core if not given.
    pub threads: Option<usize>,
    /// Busy sessions that get a thread of their own at most: two for each of its cores if none is
    /// given.
    pub own_threads: Option<usize>,
    /// What all rows in memory may take, in bytes.
    pub data_memory: usize,
    /// Where rows go that are no longer in memory; without one all of them stay there.
    pub objects: Option<Objects>,
    /// What is kept of them on the node.
    pub cache: Close,
    /// Whether the log bypasses the page cache.
    pub direct: bool,
    /// Whether each new file is read again and checked before it goes to the object store and older ones go.
    pub check_files: bool,
    /// The sessions' settings.
    pub sql: pscale_gateway::Settings,
    /// How far this machine's clock is from true time at most, if that is known.
    pub clock_error: Option<Duration>,
    /// Whether it runs fragments of the plans of other nodes; one of before there were any does not.
    pub fragments: bool,
    /// The other nodes, if it has any.
    pub cluster: Option<Membership>,
}

impl fmt::Debug for Config {
    /// All but the password.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("data", &self.data)
            .field("listen", &self.listen)
            .field("user", &self.user)
            .field("objects", &self.objects)
            .finish_non_exhaustive()
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            data: PathBuf::new(),
            listen: "127.0.0.1:5432".into(),
            user: "postgres".into(),
            password: String::new(),
            database: "postgres".into(),
            threads: None,
            own_threads: None,
            data_memory: 1 << 30,
            objects: None,
            cache: Close::default(),
            direct: true,
            check_files: true,
            sql: pscale_gateway::Settings::default(),
            clock_error: None,
            fragments: true,
            cluster: None,
        }
    }
}

/// Why a node did not start, or stopped.
#[derive(Debug)]
pub enum Error {
    /// A file or the socket.
    Io(io::Error),
    /// The log did not open or replay.
    Log(pscale_logstore::OpenError),
    /// The catalog did not load.
    Catalog(PgError),
    /// The store stopped while it ran: a restart replays the log.
    Stopped(StoreError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Log(e) => write!(f, "the log did not open: {e:?}"),
            Error::Catalog(e) => {
                write!(
                    f,
                    "the catalog did not load: {}: {}",
                    e.sqlstate(),
                    e.message
                )
            }
            Error::Stopped(e) => write!(f, "the store stopped: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_configuration_is_shown_without_its_password() {
        let c = Config {
            user: "ann".into(),
            password: "hunter2".into(),
            ..Config::default()
        };
        let shown = format!("{c:?}");
        assert!(
            shown.contains("ann") && !shown.contains("hunter2"),
            "{shown}"
        );
    }
}
