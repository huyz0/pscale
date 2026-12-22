//! What a session's volatile functions read and change: the clock, the
//! statement's start and two sources of randomness.

use std::fmt;
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};

use pscale_crypto::SecureRandom;

use super::prng::Prng;
use crate::error::{ExecError, Result, SqlState};

/// Tells the time, in microseconds of UTC since 2000-01-01.
pub type Now = Box<dyn Fn() -> i64 + Send + Sync>;

/// One session's, for as long as it lasts.
pub struct Session {
    now: Now,
    statement: AtomicI64,
    random: Mutex<Random>,
}

struct Random {
    secure: Box<dyn SecureRandom + Send>,
    /// Seeded on first use, unless by `setseed` before it.
    drawn: Option<Prng>,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut f = f.debug_struct("Session");
        f.field("statement", &self.statement)
            .finish_non_exhaustive()
    }
}

fn no_randomness() -> ExecError {
    ExecError::new(SqlState::InternalError, "could not generate random values")
}

impl Session {
    /// A session that starts now.
    pub fn new(now: Now, secure: Box<dyn SecureRandom + Send>) -> Session {
        Session {
            statement: AtomicI64::new(now()),
            now,
            random: Mutex::new(Random {
                secure,
                drawn: None,
            }),
        }
    }

    /// What time it is.
    pub fn now(&self) -> i64 {
        (self.now)()
    }

    /// Begins a statement of the client's; the time it is.
    pub fn begin(&self) -> i64 {
        let now = self.now();
        self.statement.store(now, Relaxed);
        now
    }

    /// When the client's last statement began.
    pub fn statement(&self) -> i64 {
        self.statement.load(Relaxed)
    }

    /// Fills `out` with bytes nobody can foretell.
    pub(crate) fn secret(&self, out: &mut [u8]) -> Result<()> {
        let mut random = self.random.lock().unwrap_or_else(PoisonError::into_inner);
        random.secure.fill(out).map_err(|_| no_randomness())
    }

    /// `setseed`.
    pub(crate) fn seed(&self, seed: f64) {
        let mut random = self.random.lock().unwrap_or_else(PoisonError::into_inner);
        random.drawn = Some(Prng::seeded(seed));
    }

    /// Has `f` draw numbers.
    pub(crate) fn draw<T>(&self, f: impl FnOnce(&mut Prng) -> Result<T>) -> Result<T> {
        let mut random = self.random.lock().unwrap_or_else(PoisonError::into_inner);
        let Random { secure, drawn } = &mut *random;
        if drawn.is_none() {
            let mut seed = [0; 16];
            secure.fill(&mut seed).map_err(|_| no_randomness())?;
            let (a, b) = seed.split_at(8);
            let word = |b: &[u8]| b.iter().fold(0, |v, b| v << 8 | u64::from(*b));
            *drawn = Some(Prng::new(word(a), word(b)));
        }
        drawn.as_mut().map_or_else(|| Err(no_randomness()), f)
    }
}
