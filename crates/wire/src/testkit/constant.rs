//! A constant engine for benchmarks and allocation counts: every statement is
//! `SELECT 1`, one `int4` row, and nothing in it allocates per round trip, so
//! what a measurement sees is the front end's own cost.

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use pscale_crypto::{CryptoError, SecureRandom};

use crate::engine::{
    CancelFlag, Field, Format, Params, Progress, Service, Session, StatementDesc, TxStatus,
};
use crate::error::PgError;
use crate::output::Output;
use crate::rows::{Batch, Column, Values};
use crate::scram::Verifier;
use crate::startup::Startup;

static ONE: [i32; 1] = [1];
static COLUMNS: [Column<'static>; 1] = [Column {
    values: Values::Int32(&ONE),
    validity: None,
}];

/// One role, `postgres` with password `secret`, whose sessions answer `SELECT 1`.
pub struct ConstService {
    verifier: Verifier,
}

impl Default for ConstService {
    fn default() -> Self {
        // Few iterations: logins are setup here, run thousands of times by the property tests.
        Self {
            verifier: Verifier::from_password("secret", b"constant-salt-16", 16),
        }
    }
}

impl Service for ConstService {
    type Session = ConstSession;

    fn verifier(&self, user: &str, _database: &str) -> Option<Verifier> {
        (user == "postgres").then(|| self.verifier.clone())
    }

    fn mock_secret(&self) -> [u8; 32] {
        [7; 32]
    }

    async fn open(
        &self,
        _startup: &Startup,
        _pid: u32,
        _cancel: CancelFlag,
    ) -> Result<ConstSession, PgError> {
        Ok(ConstSession)
    }
}

/// A session of [`ConstService`].
pub struct ConstSession;

impl Session for ConstSession {
    type Statement = ();
    type Portal = bool;

    fn parameter_status(&self, report: &mut dyn FnMut(&str, &str)) {
        report("server_version", super::SERVER_VERSION);
    }

    fn tx_status(&self) -> TxStatus {
        TxStatus::Idle
    }

    fn error_sent(&mut self) {}

    /// The text `wait` is answered after a wait, as for a commit.
    async fn query(&mut self, sql: &str) -> Result<bool, PgError> {
        if sql == "wait" {
            tokio::task::yield_now().await;
        }
        Ok(false)
    }

    async fn parse(&mut self, _sql: &str, _types: &[u32]) -> Result<((), StatementDesc), PgError> {
        let field = Field {
            name: "?column?".into(),
            table_oid: 0,
            column: 0,
            type_oid: 23,
            type_size: 4,
            type_modifier: -1,
        };
        Ok((
            (),
            StatementDesc {
                params: Vec::new(),
                fields: Some(vec![field]),
            },
        ))
    }

    async fn bind(
        &mut self,
        _stmt: &(),
        _params: Params<'_>,
        _formats: &[Format],
    ) -> Result<bool, PgError> {
        Ok(false)
    }

    async fn next(
        &mut self,
        done: &mut bool,
        _max_rows: u64,
        out: &mut Output<'_>,
    ) -> Result<Progress, PgError> {
        out.batch(&Batch {
            columns: &COLUMNS,
            rows: 1,
            selection: None,
        });
        out.complete("SELECT", Some(1));
        *done = true;
        Ok(Progress::Done)
    }

    async fn sync(&mut self) -> Result<(), PgError> {
        Ok(())
    }
}

/// Bytes counting up from a seed: a stand-in DRBG for tests and benches only.
pub struct CountingRandom(pub u8);

impl SecureRandom for CountingRandom {
    fn fill(&mut self, buf: &mut [u8]) -> Result<(), CryptoError> {
        for b in buf {
            *b = self.0;
            self.0 = self.0.wrapping_add(1);
        }
        Ok(())
    }
}

/// Runs a future that never waits, as the front end's futures are over a
/// `Vec` transport and a constant engine. Panics if it would wait.
pub fn now<F: Future>(fut: F) -> F::Output {
    let mut fut = pin!(fut);
    match fut.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(v) => v,
        Poll::Pending => panic!("a front-end future waited"),
    }
}
