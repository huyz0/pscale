//! A store's requests, held at will.

use super::*;

/// Lets `left` requests through and stops at the next, before or after it takes effect.
pub struct Gate {
    pub(super) inner: MemStore,
    pub(super) left: AtomicI64,
    pub(super) after: AtomicBool,
    pub(super) stopped: AtomicBool,
    pub(super) open: AtomicBool,
    /// Requests to fail once `left` is used up, in the place of stopping.
    pub(super) failing: AtomicI64,
    /// Packs of search indexes are refused, and nothing else.
    pub no_packs: AtomicBool,
}

impl Gate {
    fn pass<T: Send + 'static>(self: &Arc<Self>, run: Attempt<T>) -> Attempt<T> {
        let gate = self.clone();
        Box::pin(async move {
            let left = gate.left.fetch_sub(1, Ordering::Relaxed);
            let after = gate.after.load(Ordering::Relaxed);
            let failing = gate.failing.load(Ordering::Relaxed);
            if failing > 0 && (1 - failing..=0).contains(&left) {
                if after {
                    drop(run.await);
                    return Err(BlobError::Timeout);
                }
                return Err(BlobError::Server(500));
            }
            if failing > 0 || left != 0 {
                return run.await;
            }
            let (mut run, mut done) = (Some(run), None);
            if after {
                done = Some(run.take().expect("not run yet").await);
            }
            gate.stopped.store(true, Ordering::Relaxed);
            poll_fn(|_| {
                if gate.open.load(Ordering::Relaxed) {
                    Poll::Ready(())
                } else {
                    Poll::Pending
                }
            })
            .await;
            match (run, done) {
                (Some(run), _) => run.await,
                (None, done) => done.expect("ran"),
            }
        })
    }

    /// Stops before (or after) the `n`-th request from now.
    pub fn stop_at(&self, n: i64, after: bool) {
        self.after.store(after, Ordering::Relaxed);
        self.stopped.store(false, Ordering::Relaxed);
        self.open.store(false, Ordering::Relaxed);
        self.left.store(n, Ordering::Relaxed);
    }

    /// Fails `count` requests from the `n`-th on, before (or after) they take effect.
    pub fn fail_at(&self, n: i64, count: i64, after: bool) {
        self.after.store(after, Ordering::Relaxed);
        self.failing.store(count, Ordering::Relaxed);
        self.left.store(n, Ordering::Relaxed);
    }

    /// Whether any request failed or was stopped.
    pub fn reached(&self) -> bool {
        self.left.load(Ordering::Relaxed) < 0
    }

    /// Lets everything through, the stopped request too.
    pub fn resume(&self) {
        self.failing.store(0, Ordering::Relaxed);
        self.left.store(-1, Ordering::Relaxed);
        self.open.store(true, Ordering::Relaxed);
    }
}

pub(super) struct Gated(pub(super) Arc<Gate>);

impl Transport for Gated {
    fn get(&self, key: &ObjectKey, range: ByteRange) -> Attempt<Got> {
        self.0.pass(self.0.inner.get(key, range))
    }
    fn head(&self, key: &ObjectKey) -> Attempt<Head> {
        self.0.pass(self.0.inner.head(key))
    }
    fn put(&self, key: &ObjectKey, body: Bytes, c: PutCondition) -> Attempt<Version> {
        if self.0.no_packs.load(Ordering::Relaxed) && key.as_str().contains("/search/") {
            return Box::pin(async { Err(BlobError::Server(500)) });
        }
        self.0.pass(self.0.inner.put(key, body, c))
    }
    fn delete(&self, key: &ObjectKey) -> Attempt<()> {
        self.0.pass(self.0.inner.delete(key))
    }
    fn list(&self, prefix: &str, after: Option<&ObjectKey>) -> Attempt<ListPage> {
        self.0.pass(self.0.inner.list(prefix, after))
    }
}
