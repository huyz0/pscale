//! The in-process S3 fake: S3's semantics as `scripts/s3-conformance.py` recorded them against
//! RustFS 1.0.1 (docs/design/substrate.md section 4), with seeded faults and latency on
//! a [`Timer`], so the simulator and every test run the same requests the real store would see.

use std::collections::BTreeMap;
use std::ops::Bound;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use bytes::Bytes;
use pscale_sim::Entropy;

use crate::transport::Attempt;
use crate::{
    BlobError, ByteRange, Got, Head, ListPage, ObjectKey, Op, PutCondition, Timer, Transport,
    Version,
};

/// S3's page size for LIST.
pub const LIST_PAGE: usize = 1000;

/// Faults and latency the fake injects, each drawn per request from the seeded stream.
#[derive(Clone, Debug, PartialEq)]
pub struct Faults {
    /// Chance a request is refused with 503 SlowDown before it runs.
    pub slowdown: f64,
    /// Chance a request fails with a 500 before it runs.
    pub server_error: f64,
    /// Chance a request runs but its answer is lost: the client sees a timeout.
    pub lost_response: f64,
    /// Chance a conditional PUT is refused with 409 before it runs.
    pub conflict: f64,
    /// Latency of every request.
    pub latency: Duration,
    /// Latency added per MiB moved.
    pub per_mib: Duration,
    /// Chance a request is slow, the tail hedging exists for.
    pub slow: f64,
    /// How many times its latency a slow request takes.
    pub slow_factor: u32,
}

impl Faults {
    /// No faults and no latency.
    pub const NONE: Faults = Faults {
        slowdown: 0.0,
        server_error: 0.0,
        lost_response: 0.0,
        conflict: 0.0,
        latency: Duration::ZERO,
        per_mib: Duration::ZERO,
        slow: 0.0,
        slow_factor: 1,
    };
}

#[derive(Clone)]
struct Object {
    bytes: Bytes,
    version: Version,
}

struct State {
    objects: BTreeMap<ObjectKey, Object>,
    faults: Faults,
    entropy: Entropy,
    versions: u64,
}

/// What the fake decided for one request before running it.
struct Plan {
    refuse: Option<BlobError>,
    lose: bool,
    delay: Duration,
}

/// An in-memory object store with S3's conditional-write, range and LIST semantics.
#[derive(Clone)]
pub struct MemStore {
    state: Arc<Mutex<State>>,
    timer: Arc<dyn Timer>,
    served: Arc<[AtomicU64; 5]>,
}

impl MemStore {
    /// An empty store with no faults, sleeping on `timer`, drawing faults from `seed`.
    pub fn new(timer: Arc<dyn Timer>, seed: u64) -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                objects: BTreeMap::new(),
                faults: Faults::NONE,
                entropy: Entropy::new(seed),
                versions: 0,
            })),
            timer,
            served: Arc::new(Default::default()),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Replace the fault plan.
    pub fn set_faults(&self, faults: Faults) {
        self.state().faults = faults;
    }

    /// Requests of `op` that reached the store, failed or not: the ground truth a meter is
    /// checked against.
    pub fn served(&self, op: Op) -> u64 {
        self.served[op.index()].load(Ordering::Relaxed)
    }

    /// The stored bytes at `key`, bypassing faults, metering and latency.
    pub fn peek(&self, key: &ObjectKey) -> Option<Bytes> {
        self.state().objects.get(key).map(|o| o.bytes.clone())
    }

    /// Store `bytes` at `key` directly, as if another writer had.
    pub fn poke(&self, key: &ObjectKey, bytes: Bytes) -> Version {
        let mut state = self.state();
        let etag = Self::next_etag(&mut state);
        state.objects.insert(
            key.clone(),
            Object {
                bytes,
                version: etag.clone(),
            },
        );
        etag
    }

    fn next_etag(state: &mut State) -> Version {
        state.versions += 1;
        Version::new(&format!("\"v{:016x}\"", state.versions))
    }

    fn plan(&self, op: Op, conditional: bool, bytes: u64) -> Plan {
        self.served[op.index()].fetch_add(1, Ordering::Relaxed);
        let mut state = self.state();
        let f = state.faults.clone();
        let e = &mut state.entropy;
        let refuse = if e.chance(f.slowdown) {
            Some(BlobError::SlowDown)
        } else if e.chance(f.server_error) {
            Some(BlobError::Server(500))
        } else if conditional && e.chance(f.conflict) {
            Some(BlobError::Conflict)
        } else {
            None
        };
        let lose = refuse.is_none() && e.chance(f.lost_response);
        let mut delay = f.latency + f.per_mib.mul_f64(bytes as f64 / (1u64 << 20) as f64);
        if e.chance(f.slow) {
            delay *= f.slow_factor;
        }
        Plan {
            refuse,
            lose,
            delay,
        }
    }

    fn attempt<T: Send + 'static>(
        &self,
        plan: Plan,
        run: impl FnOnce(&mut State) -> Result<T, BlobError> + Send + 'static,
    ) -> Attempt<T> {
        let state = self.state.clone();
        let sleep = (!plan.delay.is_zero()).then(|| self.timer.sleep(plan.delay));
        Box::pin(async move {
            if let Some(sleep) = sleep {
                sleep.await;
            }
            if let Some(err) = plan.refuse {
                return Err(err);
            }
            let out = run(&mut state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()));
            if plan.lose {
                Err(BlobError::Timeout)
            } else {
                out
            }
        })
    }
}

impl Transport for MemStore {
    fn get(&self, key: &ObjectKey, range: ByteRange) -> Attempt<Got> {
        let len = match range {
            ByteRange::Span { len, .. } | ByteRange::Suffix(len) => u64::from(len),
            ByteRange::Full => self.peek(key).map_or(0, |b| b.len() as u64),
        };
        let plan = self.plan(Op::Get, false, len);
        let key = key.clone();
        self.attempt(plan, move |state| {
            let obj = state.objects.get(&key).ok_or(BlobError::NotFound)?;
            let size = obj.bytes.len() as u64;
            let (start, end) = range.resolve(size)?;
            Ok(Got {
                bytes: obj.bytes.slice(start as usize..end as usize),
                offset: start,
                object_len: size,
                version: obj.version.clone(),
            })
        })
    }

    fn head(&self, key: &ObjectKey) -> Attempt<Head> {
        let plan = self.plan(Op::Head, false, 0);
        let key = key.clone();
        self.attempt(plan, move |state| {
            let obj = state.objects.get(&key).ok_or(BlobError::NotFound)?;
            Ok(Head {
                len: obj.bytes.len() as u64,
                version: obj.version.clone(),
            })
        })
    }

    fn put(&self, key: &ObjectKey, body: Bytes, condition: PutCondition) -> Attempt<Version> {
        let plan = self.plan(Op::Put, condition != PutCondition::None, body.len() as u64);
        let key = key.clone();
        self.attempt(plan, move |state| {
            match (&condition, state.objects.get(&key)) {
                (PutCondition::IfAbsent, Some(_)) => return Err(BlobError::PreconditionFailed),
                // S3 answers 404 here; the transport contract says 412, as GCS does.
                (PutCondition::IfMatch(_), None) => return Err(BlobError::PreconditionFailed),
                (PutCondition::IfMatch(want), Some(obj)) if obj.version != *want => {
                    return Err(BlobError::PreconditionFailed);
                }
                _ => {}
            }
            let etag = Self::next_etag(state);
            state.objects.insert(
                key,
                Object {
                    bytes: body,
                    version: etag.clone(),
                },
            );
            Ok(etag)
        })
    }

    fn delete(&self, key: &ObjectKey) -> Attempt<()> {
        let plan = self.plan(Op::Delete, false, 0);
        let key = key.clone();
        self.attempt(plan, move |state| {
            state.objects.remove(&key);
            Ok(())
        })
    }

    fn list(&self, prefix: &str, after: Option<&ObjectKey>) -> Attempt<ListPage> {
        let plan = self.plan(Op::List, false, 0);
        let prefix = prefix.to_owned();
        let after = after.cloned();
        self.attempt(plan, move |state| {
            let lower = match &after {
                Some(k) => Bound::Excluded(k.clone()),
                None => Bound::Unbounded,
            };
            let mut keys = Vec::new();
            let mut truncated = false;
            for key in state
                .objects
                .range((lower, Bound::Unbounded))
                .map(|(k, _)| k)
            {
                if !key.as_str().starts_with(&prefix) {
                    if key.as_str() > prefix.as_str() {
                        break;
                    }
                    continue;
                }
                if keys.len() == LIST_PAGE {
                    truncated = true;
                    break;
                }
                keys.push(key.clone());
            }
            Ok(ListPage { keys, truncated })
        })
    }
}

#[cfg(test)]
mod tests;
