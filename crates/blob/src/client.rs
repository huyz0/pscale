//! [`Blob`]: the node's one object-store client. Every call is budgeted, metered per attempt,
//! bounded by a timeout, retried with jittered backoff when the failure is transient, and, for
//! GETs, hedged once the first attempt is slower than the recent p95.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use futures_util::future::{Either, select};
use pscale_sim::Entropy;

use crate::budget::{Budget, BudgetSettings};
use crate::hedge::{HedgeSettings, Hedger};
use crate::transport::Attempt;
use crate::{
    BlobError, ByteRange, Got, Head, ListPage, Meter, MeterSnapshot, ObjectKey, Op, Priority,
    PutCondition, Timer, Transport, Version,
};

/// Retry, timeout, budget and hedging policy: cluster settings, persisted with the cluster.
#[derive(Clone, Debug, PartialEq)]
pub struct BlobSettings {
    /// Attempts per call, the first included.
    pub max_attempts: u32,
    /// The first backoff's upper bound; each retry doubles it, with full jitter.
    pub backoff_base: Duration,
    /// The largest backoff.
    pub backoff_cap: Duration,
    /// An attempt's timeout, before the per-MiB allowance.
    pub attempt_timeout: Duration,
    /// Timeout added per MiB moved.
    pub timeout_per_mib: Duration,
    /// The node's request budget.
    pub budget: BudgetSettings,
    /// GET hedging; `None` turns it off.
    pub hedge: Option<HedgeSettings>,
}

impl Default for BlobSettings {
    fn default() -> Self {
        Self {
            max_attempts: 4,
            backoff_base: Duration::from_millis(50),
            backoff_cap: Duration::from_secs(2),
            attempt_timeout: Duration::from_secs(2),
            timeout_per_mib: Duration::from_millis(500),
            budget: BudgetSettings::default(),
            hedge: Some(HedgeSettings::default()),
        }
    }
}

struct Inner {
    transport: Arc<dyn Transport>,
    timer: Arc<dyn Timer>,
    settings: BlobSettings,
    meter: Meter,
    budget: Budget,
    hedger: Option<Hedger>,
    entropy: Mutex<Entropy>,
}

/// The node's object-store client. Cheap to clone; clones share the meter and the budget.
#[derive(Clone)]
pub struct Blob(Arc<Inner>);

impl Blob {
    /// A client over `transport`, timed by `timer`, with backoff jitter drawn from `seed`.
    pub fn new(
        transport: Arc<dyn Transport>,
        timer: Arc<dyn Timer>,
        settings: BlobSettings,
        seed: u64,
    ) -> Self {
        let budget = Budget::new(settings.budget.clone(), timer.now());
        let hedger = settings.hedge.clone().map(Hedger::new);
        Self(Arc::new(Inner {
            transport,
            timer,
            settings,
            meter: Meter::default(),
            budget,
            hedger,
            entropy: Mutex::new(Entropy::new(seed)),
        }))
    }

    /// The counters so far.
    pub fn meter(&self) -> MeterSnapshot {
        self.0.meter.snapshot()
    }

    /// The timer this client runs on.
    pub fn timer(&self) -> &Arc<dyn Timer> {
        &self.0.timer
    }

    fn timeout(&self, bytes: u64) -> Duration {
        let s = &self.0.settings;
        s.attempt_timeout
            + s.timeout_per_mib
                .mul_f64(bytes as f64 / (1u64 << 20) as f64)
    }

    fn backoff(&self, retry: u32) -> Duration {
        let s = &self.0.settings;
        let ceiling = s
            .backoff_base
            .saturating_mul(1u32 << retry.min(16))
            .min(s.backoff_cap);
        let unit = self
            .0
            .entropy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .unit();
        ceiling.mul_f64(unit)
    }

    /// One attempt, metered and bounded by its timeout.
    async fn attempt<T>(&self, op: Op, bytes: u64, attempt: Attempt<T>) -> Result<T, BlobError> {
        self.0.meter.request(op);
        let out = match select(attempt, self.0.timer.sleep(self.timeout(bytes))).await {
            Either::Left((out, _)) => out,
            Either::Right(_) => Err(BlobError::Timeout),
        };
        if out.is_err() {
            self.0.meter.error(op);
        }
        out
    }

    /// Run `make` until it succeeds, fails for good or runs out of attempts. `make` is told
    /// whether an earlier attempt failed ambiguously, and decides what each error means.
    async fn retry<T, F>(
        &self,
        op: Op,
        priority: Priority,
        bytes: u64,
        mut make: F,
    ) -> Result<T, BlobError>
    where
        F: FnMut(u32) -> Attempt<T>,
    {
        let mut last = BlobError::Timeout;
        for n in 0..self.0.settings.max_attempts {
            if n > 0 {
                self.0.meter.retry();
                self.0.timer.sleep(self.backoff(n - 1)).await;
            }
            self.0
                .budget
                .acquire(op, priority, &*self.0.timer, &self.0.meter)
                .await?;
            match self.attempt(op, bytes, make(n)).await {
                Ok(v) => return Ok(v),
                Err(e) if e.is_transient() || e == BlobError::Conflict => last = e,
                Err(e) => return Err(e),
            }
        }
        Err(BlobError::Exhausted(Box::new(last)))
    }

    /// GET `range` of `key`.
    pub async fn get(
        &self,
        key: &ObjectKey,
        range: ByteRange,
        priority: Priority,
    ) -> Result<Got, BlobError> {
        let bytes = match range {
            ByteRange::Span { len, .. } | ByteRange::Suffix(len) => u64::from(len),
            ByteRange::Full => 0,
        };
        let mut last = BlobError::Timeout;
        for n in 0..self.0.settings.max_attempts {
            if n > 0 {
                self.0.meter.retry();
                self.0.timer.sleep(self.backoff(n - 1)).await;
            }
            self.0
                .budget
                .acquire(Op::Get, priority, &*self.0.timer, &self.0.meter)
                .await?;
            match self.hedged_get(key, range, priority, bytes).await {
                Ok(got) => {
                    self.0.meter.read(got.bytes.len());
                    return Ok(got);
                }
                Err(e) if e.is_transient() => last = e,
                Err(e) => return Err(e),
            }
        }
        Err(BlobError::Exhausted(Box::new(last)))
    }

    async fn hedged_get(
        &self,
        key: &ObjectKey,
        range: ByteRange,
        priority: Priority,
        bytes: u64,
    ) -> Result<Got, BlobError> {
        let start = self.0.timer.now();
        let first = Box::pin(self.attempt(Op::Get, bytes, self.0.transport.get(key, range)));
        let Some(hedger) = &self.0.hedger else {
            return first.await;
        };
        hedger.started();
        let (hedge_answered, out) = match select(first, self.0.timer.sleep(hedger.delay())).await {
            Either::Left((out, _)) => (false, out),
            Either::Right(((), first)) => {
                if !(hedger.take() && self.0.budget.try_acquire(Op::Get, priority, &*self.0.timer))
                {
                    (false, first.await)
                } else {
                    self.0.meter.hedge();
                    let second =
                        Box::pin(self.attempt(Op::Get, bytes, self.0.transport.get(key, range)));
                    match select(first, second).await {
                        Either::Left((Ok(got), _)) => (false, Ok(got)),
                        Either::Right((Ok(got), _)) => {
                            self.0.meter.hedge_win();
                            (false, Ok(got))
                        }
                        // One failed; the other's answer stands, and if that is the hedge's it won.
                        Either::Left((Err(_), hedge)) => (true, hedge.await),
                        Either::Right((Err(_), first)) => (false, first.await),
                    }
                }
            }
        };
        if hedge_answered && out.is_ok() {
            self.0.meter.hedge_win();
        }
        if out.is_ok() {
            hedger.record(self.0.timer.now().since(start));
        }
        out
    }

    /// HEAD `key`.
    pub async fn head(&self, key: &ObjectKey, priority: Priority) -> Result<Head, BlobError> {
        let t = self.0.transport.clone();
        self.retry(Op::Head, priority, 0, |_| t.head(key)).await
    }

    /// DELETE `key`. Deleting a missing key succeeds.
    pub async fn delete(&self, key: &ObjectKey, priority: Priority) -> Result<(), BlobError> {
        let t = self.0.transport.clone();
        self.retry(Op::Delete, priority, 0, |_| t.delete(key)).await
    }

    /// One page of keys under the directory `prefix` (empty, or ending in `/`) after `after`. LIST is priced like a PUT and is never on
    /// a read, write or startup path (principles, Cost): its callers carry a `LIST:` reason.
    pub async fn list(
        &self,
        prefix: &str,
        after: Option<&ObjectKey>,
        priority: Priority,
    ) -> Result<ListPage, BlobError> {
        if !(prefix.is_empty() || prefix.ends_with('/')) {
            return Err(BlobError::InvalidKey(prefix.to_owned()));
        }
        let t = self.0.transport.clone();
        // LIST: the one call site; every caller of `Blob::list` states its own reason.
        self.retry(Op::List, priority, 0, |_| t.list(prefix, after))
            .await
    }

    /// PUT `body` at `key`, overwriting.
    pub async fn put(
        &self,
        key: &ObjectKey,
        body: Bytes,
        priority: Priority,
    ) -> Result<Version, BlobError> {
        self.put_with(key, body, PutCondition::None, priority).await
    }

    /// PUT `body` at `key` only if nothing is there (`If-None-Match: *`).
    pub async fn put_if_absent(
        &self,
        key: &ObjectKey,
        body: Bytes,
        priority: Priority,
    ) -> Result<Version, BlobError> {
        self.put_with(key, body, PutCondition::IfAbsent, priority)
            .await
    }

    /// PUT `body` at `key` only if its current version is `version`: a compare-and-swap.
    pub async fn put_if_match(
        &self,
        key: &ObjectKey,
        body: Bytes,
        version: Version,
        priority: Priority,
    ) -> Result<Version, BlobError> {
        self.put_with(key, body, PutCondition::IfMatch(version), priority)
            .await
    }

    /// A PUT whose response may be lost: when an attempt failed ambiguously and a later one is
    /// refused by its condition, the refusal may be our own earlier write. Reading the object
    /// back tells only one way: the same bytes there mean the write took effect. Other bytes or
    /// none prove nothing, since a rival may have overwritten ours with `If-Match` on our Version,
    /// so that, and any other failure after an ambiguous attempt (retries running out, a budget
    /// refusal, a final error, a failed read-back), is [`BlobError::Ambiguous`].
    /// Conditional bodies must be unique to their writer (a writer id or nonce inside), or two
    /// writers of equal bytes would both read back success.
    async fn put_with(
        &self,
        key: &ObjectKey,
        body: Bytes,
        condition: PutCondition,
        priority: Priority,
    ) -> Result<Version, BlobError> {
        let mut ambiguous = false;
        let conditional = condition != PutCondition::None;
        match self
            .put_attempts(key, body, condition, priority, &mut ambiguous)
            .await
        {
            // After an ambiguous attempt, no failure proves the write did not land: a budget
            // refusal, a final error on a retry and a failed read-back all leave it unknown.
            Err(_) if ambiguous && conditional => Err(BlobError::Ambiguous),
            out => out,
        }
    }

    async fn put_attempts(
        &self,
        key: &ObjectKey,
        body: Bytes,
        condition: PutCondition,
        priority: Priority,
        ambiguous: &mut bool,
    ) -> Result<Version, BlobError> {
        let t = self.0.transport.clone();
        let len = body.len();
        let mut last = BlobError::Timeout;
        for n in 0..self.0.settings.max_attempts {
            if n > 0 {
                self.0.meter.retry();
                self.0.timer.sleep(self.backoff(n - 1)).await;
            }
            self.0
                .budget
                .acquire(Op::Put, priority, &*self.0.timer, &self.0.meter)
                .await?;
            let attempt = t.put(key, body.clone(), condition.clone());
            match self.attempt(Op::Put, len as u64, attempt).await {
                Ok(tag) => {
                    self.0.meter.written(len);
                    return Ok(tag);
                }
                Err(BlobError::PreconditionFailed) if *ambiguous => {
                    return self.read_back(key, &body, priority).await;
                }
                Err(e) if e.is_transient() || e == BlobError::Conflict => {
                    *ambiguous |= e.is_ambiguous();
                    last = e;
                }
                Err(e) => return Err(e),
            }
        }
        Err(BlobError::Exhausted(Box::new(last)))
    }

    async fn read_back(
        &self,
        key: &ObjectKey,
        body: &Bytes,
        priority: Priority,
    ) -> Result<Version, BlobError> {
        self.0.meter.readback();
        match self.get(key, ByteRange::Full, priority).await {
            Ok(got) if got.bytes == *body => Ok(got.version),
            Ok(_) | Err(BlobError::NotFound) => Err(BlobError::Ambiguous),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests;
