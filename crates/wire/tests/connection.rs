//! `Connection` driven directly, for what the oracle conversations cannot
//! reach: results larger than the flush threshold (simple and extended), an
//! engine error in the middle of an `Execute`, a transport that fails, the
//! AC-11 message bound and buffers falling back to their idle size.

use std::io;

use pscale_wire::rows::Batch;
use pscale_wire::scram::Verifier;
use pscale_wire::startup::Startup;
use pscale_wire::testkit::{CountingRandom, ROWS, Table, message, messages, now, startup_message};
use pscale_wire::{
    CancelFlag, Config, Connection, Field, Flow, Format, IDLE_BUFFER, Output, Params, PgError,
    Progress, Service, Session, StatementDesc, Transport, TxStatus,
};

/// Statements: `big` (three batches of the benchmark table), `fail` (one
/// batch, then an error), anything else one empty `SELECT 0`.
struct TableService(Table);

struct TableSession<'t>(&'t Table, CancelFlag);

#[derive(Clone, Copy)]
enum Stmt {
    Big,
    Fail,
    Other,
}

fn fields() -> Vec<Field> {
    ["a", "b", "c", "d"]
        .iter()
        .zip([23u32, 20, 25, 16])
        .map(|(n, t)| Field {
            name: (*n).into(),
            table_oid: 0,
            column: 0,
            type_oid: t,
            type_size: -1,
            type_modifier: -1,
        })
        .collect()
}

impl Service for &'static TableService {
    type Session = TableSession<'static>;

    fn verifier(&self, _user: &str, _database: &str) -> Option<Verifier> {
        Some(Verifier::from_password("pw", b"0123456789abcdef", 1))
    }

    fn mock_secret(&self) -> [u8; 32] {
        [1; 32]
    }

    async fn open(
        &self,
        _s: &Startup,
        cancel: CancelFlag,
    ) -> Result<TableSession<'static>, PgError> {
        Ok(TableSession(&self.0, cancel))
    }
}

impl Session for TableSession<'_> {
    type Statement = Stmt;
    type Portal = (Stmt, u32, u64);

    fn parameter_status(&self, _report: &mut dyn FnMut(&str, &str)) {}

    fn tx_status(&self) -> TxStatus {
        TxStatus::Idle
    }

    async fn query(&mut self, sql: &str) -> Result<(Stmt, u32, u64), PgError> {
        Ok((stmt(sql), 0, 0))
    }

    async fn parse(&mut self, sql: &str, _t: &[u32]) -> Result<(Stmt, StatementDesc), PgError> {
        Ok((
            stmt(sql),
            StatementDesc {
                params: vec![],
                fields: Some(fields()),
            },
        ))
    }

    async fn bind(
        &mut self,
        s: &Stmt,
        _p: Params<'_>,
        _f: &[Format],
    ) -> Result<(Stmt, u32, u64), PgError> {
        Ok((*s, 0, 0))
    }

    async fn next(
        &mut self,
        p: &mut (Stmt, u32, u64),
        max_rows: u64,
        out: &mut Output<'_>,
    ) -> Result<Progress, PgError> {
        if self.1.is_cancelled() {
            return Err(PgError::error(
                *b"57014",
                "canceling statement due to user request",
            ));
        }
        let columns = self.0.columns();
        if p.1 == 0 && p.2 == 0 {
            out.fields(&fields());
        }
        // One batch per call, from row p.2 of pass p.1 over the table.
        let (stmt, pass, at) = *p;
        if let Stmt::Other = stmt {
            out.complete("SELECT", Some(0));
            return Ok(Progress::Done);
        }
        if max_rows == 0 {
            out.suspended();
            return Ok(Progress::Done);
        }
        let n = (ROWS - at as usize).min(max_rows.min(u64::from(u32::MAX)) as usize);
        let sel: Vec<u32> = (at as u32..at as u32 + n as u32).collect();
        out.batch(&Batch {
            columns: &columns,
            rows: ROWS,
            selection: Some(&sel),
        });
        p.2 = at + n as u64;
        if p.2 == ROWS as u64 {
            p.1 = pass + 1;
            p.2 = 0;
        }
        match (stmt, p.1) {
            (Stmt::Fail, 2) => Err(PgError::error(*b"22012", "division by zero")),
            (Stmt::Big, 3) => {
                out.complete("SELECT", Some(3 * ROWS as u64));
                Ok(Progress::Done)
            }
            _ => Ok(Progress::More),
        }
    }

    async fn sync(&mut self) -> Result<(), PgError> {
        Ok(())
    }
}

fn stmt(sql: &str) -> Stmt {
    match sql {
        "big" => Stmt::Big,
        "fail" => Stmt::Fail,
        _ => Stmt::Other,
    }
}

/// Records each write separately, so a test sees where output was flushed.
#[derive(Default)]
struct Writes(Vec<Vec<u8>>);

impl Transport for Writes {
    async fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        self.0.push(buf.to_vec());
        Ok(())
    }
}

/// A transport whose writes fail.
struct Broken;

impl Transport for Broken {
    async fn write_all(&mut self, _buf: &[u8]) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "gone"))
    }
}

fn service() -> &'static TableService {
    Box::leak(Box::new(TableService(Table::default())))
}

fn config(max: usize) -> Config {
    Config {
        max_message_bytes: max,
        pid: 1,
        key: 2,
    }
}

/// A connection after startup and a SCRAM login with one iteration.
fn ready(svc: &'static TableService, max: usize) -> Connection<&'static TableService> {
    ready_with(svc, max, CancelFlag::new())
}

fn ready_with(
    svc: &'static TableService,
    max: usize,
    cancel: CancelFlag,
) -> Connection<&'static TableService> {
    let mut conn = Connection::new(config(max), cancel);
    let mut rng = CountingRandom(3);
    let mut out = Vec::new();
    conn.feed(&startup_message("u", "postgres"));
    now(conn.process(&svc, &mut rng, &mut out)).unwrap();
    let first = b"n,,n=,r=abc";
    let mut b = b"SCRAM-SHA-256\0".to_vec();
    b.extend_from_slice(&(first.len() as i32).to_be_bytes());
    b.extend_from_slice(first);
    out.clear();
    conn.feed(&message(b'p', &b));
    now(conn.process(&svc, &mut rng, &mut out)).unwrap();
    let server_first = String::from_utf8(messages(&out)[0].1[4..].to_vec()).unwrap();
    let nonce = server_first
        .split(',')
        .find_map(|p| p.strip_prefix("r="))
        .unwrap();
    let salted =
        pscale_crypto::pbkdf2_hmac_sha256(b"pw", b"0123456789abcdef", 1.try_into().unwrap());
    let ck = pscale_crypto::hmac_sha256(&salted, b"Client Key");
    let without = format!("c=biws,r={nonce}");
    let auth = format!("n=,r=abc,{server_first},{without}");
    let sig = pscale_crypto::hmac_sha256(&pscale_crypto::sha256(&ck), auth.as_bytes());
    let proof: Vec<u8> = ck.iter().zip(sig).map(|(a, b)| a ^ b).collect();
    out.clear();
    conn.feed(&message(
        b'p',
        format!("{without},p={}", pscale_wire::scram::base64_encode(&proof)).as_bytes(),
    ));
    assert_eq!(
        now(conn.process(&svc, &mut rng, &mut out)).unwrap(),
        Flow::Continue
    );
    assert_eq!(messages(&out).last().unwrap().0, b'Z');
    conn
}

fn query(sql: &str) -> Vec<u8> {
    let mut b = sql.as_bytes().to_vec();
    b.push(0);
    message(b'Q', &b)
}

fn tags(writes: &Writes) -> Vec<u8> {
    messages(&writes.0.concat()).iter().map(|m| m.0).collect()
}

#[test]
fn a_large_simple_result_is_flushed_as_it_goes() {
    let svc = service();
    let mut conn = ready(svc, 1 << 20);
    let mut io = Writes::default();
    conn.feed(&query("big"));
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    assert!(
        io.0.len() >= 3,
        "flushed during the statement: {} writes",
        io.0.len()
    );
    let t = tags(&io);
    assert_eq!(t.iter().filter(|&&t| t == b'D').count(), 3 * ROWS);
    assert_eq!(&t[t.len() - 2..], b"CZ");
    // Input and output each back at their idle size: shrunk, not freed.
    assert_eq!(conn.buffer_capacity(), 2 * IDLE_BUFFER);
}

#[test]
fn a_large_execute_is_flushed_as_it_goes_and_an_engine_error_ends_the_batch() {
    let svc = service();
    let mut conn = ready(svc, 1 << 20);
    let mut io = Writes::default();
    let mut m = message(b'P', b"\0big\0\0\0");
    m.extend(message(b'B', b"\0\0\0\0\0\0\0\0"));
    m.extend(message(b'E', b"\0\0\0\0\0"));
    m.extend(message(b'P', b"f\0fail\0\0\0"));
    m.extend(message(b'B', b"p\0f\0\0\0\0\0\0\0"));
    m.extend(message(b'E', b"p\0\0\0\0\0"));
    m.extend(message(b'S', b""));
    // The portal is gone after the Sync: executing it again is 34000.
    m.extend(message(b'E', b"p\0\0\0\0\0"));
    m.extend(message(b'S', b""));
    conn.feed(&m);
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    assert!(io.0.len() >= 3, "{} writes", io.0.len());
    let all = io.0.concat();
    let msgs = messages(&all);
    let t: Vec<u8> = msgs.iter().map(|m| m.0).collect();
    // Rows sent before the engine's error stay sent, as in Postgres.
    assert_eq!(t.iter().filter(|&&t| t == b'D').count(), 5 * ROWS);
    let tail: Vec<u8> = t.iter().copied().filter(|&t| t != b'D').collect();
    assert_eq!(tail, b"12C12EZEZ");
    let errors: Vec<&[u8]> = msgs.iter().filter(|m| m.0 == b'E').map(|m| m.1).collect();
    let has = |e: &[u8], s: &[u8]| e.windows(s.len()).any(|w| w == s);
    assert!(has(errors[0], b"C22012\0"));
    assert!(has(errors[1], b"Mportal \"p\" does not exist\0"));
}

#[test]
fn a_message_over_the_bound_closes_before_its_body_is_buffered() {
    let svc = service();
    let mut conn = ready(svc, 1 << 20);
    let mut io = Vec::new();
    // A Query declaring 2 MiB with only its header sent: refused at the header.
    let mut m = vec![b'Q'];
    m.extend_from_slice(&((2u32 << 20) + 4).to_be_bytes());
    conn.feed(&m);
    assert_eq!(
        now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap(),
        Flow::Close
    );
    assert!(io.is_empty(), "closed with no reply");
    // Once closed, further input is not read.
    conn.feed(&query("SELECT 1"));
    assert_eq!(
        now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap(),
        Flow::Close
    );
    assert!(io.is_empty());
}

#[test]
fn buffers_fall_back_to_idle_size_after_a_large_message() {
    let svc = service();
    let mut conn = ready(svc, 1 << 20);
    let mut io = Vec::new();
    let big = "x".repeat(512 << 10);
    conn.feed(&query(&big));
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    assert_eq!(messages(&io).last().unwrap().0, b'Z');
    // Input and output each back at their idle size: shrunk, not freed.
    assert_eq!(conn.buffer_capacity(), 2 * IDLE_BUFFER);
    // A message arriving in pieces is held until complete.
    io.clear();
    let q = query("SELECT 2");
    conn.feed(&q[..3]);
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    assert!(io.is_empty());
    conn.feed(&q[3..]);
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    assert_eq!(messages(&io).last().unwrap().0, b'Z');
}

#[test]
fn a_failing_transport_is_an_error_not_a_panic() {
    let svc = service();
    let mut conn = ready(svc, 1 << 20);
    conn.feed(&query("big"));
    let err = now(conn.process(&svc, &mut CountingRandom(0), &mut Broken)).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
    let mut conn = ready(svc, 1 << 20);
    conn.feed(&message(b'H', b""));
    let err = now(conn.process(&svc, &mut CountingRandom(0), &mut Broken)).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
}

#[test]
fn a_small_result_is_one_write() {
    let svc = service();
    let mut conn = ready(svc, 1 << 20);
    let mut io = Writes::default();
    let mut m = query("SELECT 0");
    m.extend(query("SELECT 0"));
    conn.feed(&m);
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    assert_eq!(
        io.0.len(),
        1,
        "replies to a batch of input go out in one write"
    );
    assert_eq!(tags(&io), b"TCZTCZ");
}

#[test]
fn a_cancel_is_kept_while_a_message_is_arriving_and_dropped_when_idle() {
    let svc = service();
    let cancel = CancelFlag::new();
    let mut conn = ready_with(svc, 1 << 20, cancel.clone());
    let mut io = Writes::default();
    // Set while idle: dropped when the next command starts arriving.
    cancel.cancel();
    let q = query("SELECT 0");
    conn.feed(&q[..2]);
    // Set while the command is half read: kept for it.
    cancel.cancel();
    conn.feed(&q[2..]);
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    let all = io.0.concat();
    let msgs = messages(&all);
    assert_eq!(msgs[0].0, b'E');
    assert!(msgs[0].1.windows(7).any(|w| w == b"C57014\0"));
    // The same through `input`, as the listener reads.
    let mut io = Writes::default();
    cancel.cancel();
    conn.input().extend_from_slice(&q[..2]);
    cancel.cancel();
    conn.input().extend_from_slice(&q[2..]);
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    assert_eq!(tags(&io), b"EZ");
    // Idle again: an old cancel does not reach the next command.
    let mut io = Writes::default();
    conn.feed(&q);
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    assert_eq!(tags(&io), b"TCZ");
    let mut io = Writes::default();
    cancel.cancel();
    conn.input().extend_from_slice(&q);
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    assert_eq!(tags(&io), b"TCZ");
}

/// `Execute` with a row limit, where the engine sends at most one batch per
/// call: the wire counts the rows sent and asks only for what is left.
#[test]
fn a_row_limit_spans_engine_calls() {
    let svc = service();
    let mut conn = ready(svc, 1 << 20);
    let mut io = Writes::default();
    let mut m = message(b'P', b"\0big\0\0\0");
    m.extend(message(b'B', b"\0\0\0\0\0\0\0\0"));
    m.extend(message(
        b'E',
        &[&b"\0"[..], &3000u32.to_be_bytes()].concat(),
    ));
    m.extend(message(b'E', b"\0\0\0\0\0"));
    m.extend(message(b'S', b""));
    conn.feed(&m);
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    let t = tags(&io);
    let at = t.iter().position(|&t| t == b's').expect("PortalSuspended");
    assert_eq!(t[..at].iter().filter(|&&t| t == b'D').count(), 3000);
    assert_eq!(
        t[at..].iter().filter(|&&t| t == b'D').count(),
        3 * ROWS - 3000
    );
    let rest: Vec<u8> = t.iter().copied().filter(|&t| t != b'D').collect();
    assert_eq!(rest, b"12sCZ");
}

/// A named portal and the unnamed one live side by side in a transaction.
#[test]
fn a_named_portal_leaves_the_unnamed_one_alone() {
    let svc = service();
    let mut conn = ready(svc, 1 << 20);
    let mut io = Writes::default();
    let mut m = message(b'P', b"s\0SELECT 0\0\0\0");
    m.extend(message(b'B', b"\0s\0\0\0\0\0\0\0"));
    m.extend(message(b'B', b"p\0s\0\0\0\0\0\0\0"));
    m.extend(message(b'E', b"\0\0\0\0\0"));
    m.extend(message(b'E', b"p\0\0\0\0\0"));
    m.extend(message(b'S', b""));
    conn.feed(&m);
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    let all = io.0.concat();
    assert_eq!(tags(&io), b"122CCZ", "{:?}", String::from_utf8_lossy(&all));
}
