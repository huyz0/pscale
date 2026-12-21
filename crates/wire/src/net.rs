//! The Tokio listener: one task per connection, each running a
//! [`Connection`] over its socket, and the table `CancelRequest` looks up.
//! The one file of this crate that spawns tasks and reads the module's DRBG
//! (`scripts/nondeterminism-files.txt`): everything it drives is sans-I/O.

use std::collections::BTreeMap;
use std::io;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use pscale_crypto::SecureRandom;
use pscale_crypto::module::ModuleRandom;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::conn::{Config, Connection, DEFAULT_MAX_MESSAGE, Flow, IDLE_BUFFER, Transport};
use crate::engine::{CancelFlag, Service};

impl Transport for TcpStream {
    async fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        AsyncWriteExt::write_all(self, buf).await
    }
}

type Cancels = Arc<Mutex<BTreeMap<u32, (u32, CancelFlag)>>>;

/// Serves Postgres clients for one [`Service`].
pub struct Server<S: Service> {
    svc: Arc<S>,
    cancels: Cancels,
    next_pid: Arc<AtomicU32>,
    max_message_bytes: usize,
}

impl<S: Service> Clone for Server<S> {
    fn clone(&self) -> Self {
        Self {
            svc: Arc::clone(&self.svc),
            cancels: Arc::clone(&self.cancels),
            next_pid: Arc::clone(&self.next_pid),
            max_message_bytes: self.max_message_bytes,
        }
    }
}

impl<S: Service> Server<S> {
    /// A server for `svc` with the default message bound.
    pub fn new(svc: S) -> Self {
        Self::with_max_message(svc, DEFAULT_MAX_MESSAGE)
    }

    /// A server whose connections refuse messages over `max_message_bytes`.
    pub fn with_max_message(svc: S, max_message_bytes: usize) -> Self {
        Self {
            svc: Arc::new(svc),
            cancels: Arc::default(),
            next_pid: Arc::new(AtomicU32::new(1)),
            max_message_bytes,
        }
    }

    /// Sessions that have a process id and have not ended.
    pub fn sessions(&self) -> usize {
        self.cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Accepts connections until the listener fails, one task each.
    pub async fn run(self, listener: TcpListener) -> io::Result<()> {
        loop {
            let (stream, _) = listener.accept().await?;
            let server = self.clone();
            tokio::spawn(async move {
                // A connection's I/O error ends that connection only.
                let _ = server.serve(stream).await;
            });
        }
    }

    /// Runs one connection to its end.
    pub async fn serve(&self, mut stream: TcpStream) -> io::Result<()> {
        stream.set_nodelay(true)?;
        let mut rng = ModuleRandom::new();
        let mut key = [0u8; 4];
        rng.fill(&mut key)
            .map_err(|_| io::Error::other("no randomness for the cancel key"))?;
        let key = u32::from_be_bytes(key);
        let pid = self.next_pid.fetch_add(1, Ordering::Relaxed);
        let flag = CancelFlag::new();
        let config = Config {
            max_message_bytes: self.max_message_bytes,
            pid,
            key,
        };
        let mut conn: Connection<S> = Connection::new(config, flag.clone());
        self.cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(pid, (key, flag));
        let result = self.drive(&mut conn, &mut stream, &mut rng).await;
        self.cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&pid);
        result
    }

    async fn drive(
        &self,
        conn: &mut Connection<S>,
        stream: &mut TcpStream,
        rng: &mut ModuleRandom,
    ) -> io::Result<()> {
        loop {
            let input = conn.input();
            // At least half an idle buffer free for the read; a no-op when there is.
            input.reserve(IDLE_BUFFER / 2);
            if stream.read_buf(input).await? == 0 {
                return Ok(());
            }
            match conn.process(&self.svc, rng, stream).await? {
                Flow::Continue => {}
                Flow::Close => return Ok(()),
                Flow::Cancel { pid, key } => {
                    let cancels = self.cancels.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Some((k, flag)) = cancels.get(&pid)
                        && *k == key
                    {
                        flag.cancel();
                    }
                    return Ok(());
                }
            }
        }
    }
}
