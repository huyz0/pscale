//! One client connection: the protocol state machine from the first packet to
//! `Terminate`. Input arrives through [`Connection::feed`]; output leaves
//! through a [`Transport`]. Startup and authentication live here, the
//! query messages in `extended.rs`.

use std::collections::BTreeMap;
use std::future::Future;
use std::io;
use std::sync::Arc;

use pscale_crypto::SecureRandom;

use crate::budget::MemoryBudget;
use crate::engine::{CancelFlag, Format, Service, Session, StatementDesc, TxStatus};
use crate::error::{PgError, code};
use crate::out::Out;
use crate::portable::Statements;
use crate::read::Reader;
use crate::scram::{Exchange, MECHANISM};
use crate::startup::{self, MAX_STARTUP_BODY, NEWEST_MINOR, Packet, Refusal, Startup};

/// Where output goes: a socket, or a buffer in tests and benches.
pub trait Transport: Send {
    /// Sends all that is in `out`, whole messages; the caller clears it then.
    fn send(&mut self, out: &mut Out) -> impl Future<Output = io::Result<()>> + Send;
}

impl Transport for Vec<u8> {
    async fn send(&mut self, out: &mut Out) -> io::Result<()> {
        self.extend_from_slice(out.bytes());
        Ok(())
    }
}

/// What the caller does after [`Connection::process`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flow {
    /// Read more input.
    Continue,
    /// Close the connection.
    Close,
    /// The client is who it says: [`Connection::begin`] its session here, or elsewhere. Only of a
    /// [`Connection::movable`] one.
    Authenticated,
    /// The session's data is served elsewhere now, and nothing is under way: what is in
    /// [`Connection::input`] has not been handled. Only of a [`Connection::movable`] one.
    Moved,
    /// Cancel the session with this process id and key, then close.
    Cancel {
        /// The target's process id.
        pid: u32,
        /// The target's secret key.
        key: u32,
    },
}

/// Per-connection limits and identity.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    /// The largest message accepted; a longer declared length closes the connection.
    pub max_message_bytes: usize,
    /// The process id `BackendKeyData` reports.
    pub pid: u32,
    /// The secret key `BackendKeyData` reports.
    pub key: u32,
}

/// The default `max_message_bytes`: 64 MiB (OQ-51).
pub const DEFAULT_MAX_MESSAGE: usize = 64 << 20;
/// The size buffers return to once idle (AC-11).
pub const IDLE_BUFFER: usize = 8 << 10;
/// Output is written to the transport once it holds this much.
pub(crate) const FLUSH_AT: usize = 32 << 10;
/// Postgres's bound on one SASL message (`PG_MAX_AUTH_TOKEN_LENGTH`).
const MAX_AUTH_MESSAGE: usize = 65_535;

pub(crate) enum Phase {
    Startup {
        ssl_done: bool,
        gss_done: bool,
    },
    Auth {
        exchange: Box<Exchange>,
        step: AuthStep,
    },
    Ready,
    Closed,
}

pub(crate) struct Stmt<S: Service> {
    pub(crate) stmt: <S::Session as Session>::Statement,
    pub(crate) desc: Arc<StatementDesc>,
}

pub(crate) struct Slot<S: Service> {
    pub(crate) portal: <S::Session as Session>::Portal,
    pub(crate) desc: Arc<StatementDesc>,
    /// The result format codes as bound, which `Describe` reports unchanged.
    pub(crate) codes: Vec<i16>,
    /// The same codes resolved, an unknown code read as text.
    pub(crate) formats: Vec<Format>,
    /// The first unknown code, which fails `Execute` as `printtup` does.
    pub(crate) bad_code: Option<i16>,
}

/// One client connection.
pub struct Connection<S: Service> {
    pub(crate) config: Config,
    pub(crate) phase: Phase,
    pub(crate) startup: Startup,
    pub(crate) session: Option<S::Session>,
    pub(crate) cancel: CancelFlag,
    pub(crate) input: Vec<u8>,
    pub(crate) out: Out,
    pub(crate) statements: BTreeMap<Box<str>, Stmt<S>>,
    pub(crate) unnamed_statement: Option<Stmt<S>>,
    pub(crate) portals: BTreeMap<Box<str>, Slot<S>>,
    pub(crate) unnamed_portal: Option<Slot<S>>,
    pub(crate) spare: (Vec<i16>, Vec<Format>),
    pub(crate) param_types: Vec<u32>,
    pub(crate) skip_until_sync: bool,
    /// Whether the session may go on at another node.
    pub(crate) movable: bool,
    /// Statements of a session that began elsewhere, prepared again when they are named.
    pub(crate) recalled: Statements,
    /// The node budget large messages are charged to, if any.
    budget: Option<Arc<MemoryBudget>>,
    /// Bytes this connection holds from `budget`.
    charged: usize,
}

impl<S: Service> Connection<S> {
    /// A connection waiting for its first packet.
    pub fn new(config: Config, cancel: CancelFlag) -> Self {
        Self {
            config,
            phase: Phase::Startup {
                ssl_done: false,
                gss_done: false,
            },
            startup: Startup::default(),
            session: None,
            cancel,
            input: Vec::with_capacity(IDLE_BUFFER),
            out: Out::with_capacity(IDLE_BUFFER),
            statements: BTreeMap::new(),
            unnamed_statement: None,
            portals: BTreeMap::new(),
            unnamed_portal: None,
            spare: (Vec::new(), Vec::new()),
            param_types: Vec::new(),
            skip_until_sync: false,
            movable: false,
            recalled: Statements::new(),
            budget: None,
            charged: 0,
        }
    }

    /// The same connection, charging `budget` for input beyond its idle buffer.
    #[must_use]
    pub fn with_budget(mut self, budget: Arc<MemoryBudget>) -> Self {
        self.budget = Some(budget);
        self
    }

    /// Makes room for a message of `need` bytes starting at `pos`, first
    /// taking from the node budget what it holds beyond the idle buffer.
    /// Messages already handled are dropped first, moving `pos` to 0, so the
    /// buffer never holds more than was charged. False, growing nothing,
    /// when the budget cannot cover it.
    pub(crate) fn make_room(&mut self, pos: &mut usize, need: usize) -> bool {
        let extra = need.saturating_sub(IDLE_BUFFER);
        if extra > self.charged {
            if let Some(budget) = &self.budget
                && !budget.take(extra - self.charged)
            {
                return false;
            }
            self.charged = extra;
        }
        let have = self.input.len() - *pos;
        if self.input.capacity() - *pos < need && *pos > 0 {
            // Only the partial message moves: `have` bytes.
            self.input.drain(..*pos);
            *pos = 0;
        }
        self.input.reserve_exact(need.saturating_sub(have));
        true
    }

    fn release(&mut self) {
        if let Some(budget) = &self.budget {
            budget.give(self.charged);
        }
        self.charged = 0;
    }

    /// Appends bytes read from the client.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.input.extend_from_slice(bytes);
    }

    /// The input buffer, for a reader that fills it in place.
    pub fn input(&mut self) -> &mut Vec<u8> {
        &mut self.input
    }

    /// Bytes the input and output buffers hold allocated, for the memory bound.
    pub fn buffer_capacity(&self) -> usize {
        self.input.capacity() + self.out.capacity()
    }

    /// The session's transaction status, idle before startup completes.
    pub fn tx_status(&self) -> TxStatus {
        self.session
            .as_ref()
            .map_or(TxStatus::Idle, Session::tx_status)
    }

    /// Handles every complete message in the input, writing replies to `io`.
    pub async fn process<T: Transport>(
        &mut self,
        svc: &S,
        rng: &mut (dyn SecureRandom + Send),
        io: &mut T,
    ) -> io::Result<Flow> {
        let mut pos = 0;
        let flow = loop {
            let step = match self.phase {
                Phase::Startup { .. } => self.startup_packet(svc, rng, &mut pos),
                Phase::Auth { .. } => self.auth_message(&mut pos),
                Phase::Ready if self.has_moved(pos) => Step::Stop(Flow::Moved),
                Phase::Ready => self.ready_message(&mut pos, io).await?,
                Phase::Closed => Step::Stop(Flow::Close),
            };
            match step {
                // Replies to a long pipeline go out as they pile up, as
                // Postgres sends whenever its buffer fills, and at once after
                // `ReadyForQuery` or an error, which Postgres flushes.
                Step::More if self.out.urgent() || self.out.len() >= FLUSH_AT => {
                    io.send(&mut self.out).await?;
                    self.out.clear();
                }
                Step::More => {}
                Step::Wait => break Flow::Continue,
                Step::Open if self.movable => break Flow::Authenticated,
                Step::Open => {
                    if let Some(flow) = self.open(svc).await {
                        break flow;
                    }
                }
                Step::Stop(flow) => {
                    self.phase = Phase::Closed;
                    break flow;
                }
            }
        };
        self.input.drain(..pos);
        // As Postgres: output that ends a command batch (`ReadyForQuery`), an
        // error or notice, anything before authentication completes and a
        // closing connection go out now; results inside a pipeline wait for
        // its `Sync` or `Flush` or a full buffer, so a pipeline's replies are
        // not split into a write per read.
        // (A full buffer has gone out in the loop already, at `Step::More`.)
        let now = self.out.urgent()
            || !matches!(self.phase, Phase::Ready)
            || !matches!(flow, Flow::Continue);
        if now && !self.out.is_empty() {
            io.send(&mut self.out).await?;
            self.out.clear();
        }
        if self.input.is_empty() {
            self.input.shrink_to(IDLE_BUFFER);
            self.release();
        }
        self.out.shrink_to(IDLE_BUFFER);
        Ok(flow)
    }

    pub(crate) fn fatal(&mut self, e: &PgError) -> Step {
        self.out.error(e);
        Step::Stop(Flow::Close)
    }

    fn startup_packet(
        &mut self,
        svc: &S,
        rng: &mut (dyn SecureRandom + Send),
        pos: &mut usize,
    ) -> Step {
        let buf = &self.input[*pos..];
        let Some(len) = buf.get(..4) else {
            return Step::Wait;
        };
        let len = u32::from_be_bytes([len[0], len[1], len[2], len[3]]) as usize;
        let Some(body_len) = len
            .checked_sub(4)
            .filter(|n| (4..=MAX_STARTUP_BODY).contains(n))
        else {
            return Step::Stop(Flow::Close);
        };
        let Some(body) = buf.get(4..len) else {
            return Step::Wait;
        };
        let packet = startup::decode(body);
        let rest = buf.len() - len;
        debug_assert_eq!(body.len(), body_len);
        *pos += len;
        let Phase::Startup { ssl_done, gss_done } = &mut self.phase else {
            unreachable!()
        };
        match packet {
            Err(Refusal::Close) => Step::Stop(Flow::Close),
            Err(Refusal::Fatal(e)) => self.fatal(&e),
            Err(Refusal::FatalV2(e)) => {
                self.out.error_v2(&e);
                Step::Stop(Flow::Close)
            }
            Ok(Packet::Cancel { pid, key }) => Step::Stop(Flow::Cancel { pid, key }),
            Ok(p @ (Packet::Ssl | Packet::GssEnc)) => {
                let ssl = p == Packet::Ssl;
                let done = if ssl { ssl_done } else { gss_done };
                if *done {
                    let code = if ssl {
                        startup::SSL_REQUEST
                    } else {
                        startup::GSSENC_REQUEST
                    };
                    return self.fatal(&PgError::fatal(
                        code::FEATURE_NOT_SUPPORTED,
                        format!(
                            "unsupported frontend protocol {}.{}: server supports 3.0 to 3.{NEWEST_MINOR}",
                            code >> 16,
                            code & 0xffff
                        ),
                    ));
                }
                *done = true;
                self.out.byte(b'N');
                if rest > 0 {
                    let what = if ssl {
                        "SSL request"
                    } else {
                        "GSSAPI encryption request"
                    };
                    return self.fatal(
                        &PgError::fatal(code::PROTOCOL_VIOLATION, format!("received unencrypted data after {what}"))
                            .with_detail("This could be either a client-software bug or evidence of an attempted man-in-the-middle attack."),
                    );
                }
                Step::More
            }
            Ok(Packet::Startup(s)) => {
                if s.minor > NEWEST_MINOR || !s.protocol_options.is_empty() {
                    let opts: Vec<&str> = s.protocol_options.iter().map(String::as_str).collect();
                    self.out.negotiate_protocol(u32::from(NEWEST_MINOR), &opts);
                }
                let verifier = svc.verifier(&s.user, &s.database);
                match Exchange::new(verifier, &s.user, &svc.mock_secret(), rng) {
                    Ok(x) => {
                        self.startup = s;
                        self.out.auth_sasl(&[MECHANISM]);
                        self.phase = Phase::Auth {
                            exchange: Box::new(x),
                            step: AuthStep::Initial,
                        };
                        Step::More
                    }
                    Err(e) => self.fatal(&e),
                }
            }
        }
    }

    fn auth_message(&mut self, pos: &mut usize) -> Step {
        let buf = &self.input[*pos..];
        let Some(&tag) = buf.first() else {
            return Step::Wait;
        };
        if tag != b'p' {
            return self.fatal(&PgError::fatal(
                code::PROTOCOL_VIOLATION,
                format!("expected SASL response, got message type {tag}"),
            ));
        }
        let Some(len) = buf.get(1..5) else {
            return Step::Wait;
        };
        let len = u32::from_be_bytes([len[0], len[1], len[2], len[3]]) as usize;
        if !(4..=MAX_AUTH_MESSAGE).contains(&len) {
            return Step::Stop(Flow::Close);
        }
        let Some(body) = buf.get(5..1 + len) else {
            return Step::Wait;
        };
        *pos += 1 + len;
        let Phase::Auth { exchange, step } = &mut self.phase else {
            unreachable!()
        };
        let user = &self.startup.user;
        let reply = match *step {
            AuthStep::Initial => match initial_response(body) {
                // No initial response: ask for the client's first message, as Postgres does.
                Ok(None) => {
                    *step = AuthStep::First;
                    Ok((11, Vec::new()))
                }
                Ok(Some(data)) => {
                    *step = AuthStep::Final;
                    exchange.client_first(MECHANISM, data).map(|v| (11, v))
                }
                Err(e) => Err(e),
            },
            AuthStep::First => {
                *step = AuthStep::Final;
                exchange.client_first(MECHANISM, body).map(|v| (11, v))
            }
            AuthStep::Final => exchange.client_final(body, user).map(|v| (12, v)),
        };
        match reply {
            Ok((11, data)) => {
                self.out.auth(11, &data);
                Step::More
            }
            Ok((_, data)) => {
                self.out.auth(12, &data);
                self.out.auth(0, &[]);
                Step::Open
            }
            Err(e) => self.fatal(&e),
        }
    }

    async fn open(&mut self, svc: &S) -> Option<Flow> {
        let e = self.begin(svc, None).await.err()?;
        self.out.error(&e);
        self.phase = Phase::Closed;
        Some(Flow::Close)
    }
}

/// What one turn of the loop decided.
pub(crate) enum Step {
    /// A message was handled; look for the next.
    More,
    /// The input holds no complete message.
    Wait,
    /// Authentication succeeded: open the session.
    Open,
    /// Stop with this flow.
    Stop(Flow),
}

/// Where a SASL exchange stands.
#[derive(Clone, Copy, Debug)]
pub(crate) enum AuthStep {
    /// Waiting for `SASLInitialResponse`.
    Initial,
    /// The initial response carried no data: waiting for `client-first-message`.
    First,
    /// Waiting for `client-final-message`.
    Final,
}

/// The initial data of a `SASLInitialResponse` for SCRAM-SHA-256, or `None`
/// when the client sent length -1. As Postgres, the mechanism is checked
/// before the rest of the message is read.
fn initial_response(body: &[u8]) -> Result<Option<&[u8]>, PgError> {
    let bad = |m: &'static str| PgError::fatal(code::PROTOCOL_VIOLATION, m);
    let mut r = Reader::new(body);
    let mech = r.cstr().map_err(|_| bad("invalid string in message"))?;
    if mech != MECHANISM {
        return Err(bad(
            "client selected an invalid SASL authentication mechanism",
        ));
    }
    let n = r
        .i32()
        .map_err(|_| bad("insufficient data left in message"))?;
    let data = match n {
        -1 => None,
        // Any other negative length reads as a huge one and fails as Postgres's does.
        n => Some(
            r.bytes(n as usize)
                .map_err(|_| bad("insufficient data left in message"))?,
        ),
    };
    if !r.is_empty() {
        return Err(bad("invalid message format"));
    }
    Ok(data)
}

impl<S: Service> Drop for Connection<S> {
    fn drop(&mut self) {
        self.release();
    }
}
