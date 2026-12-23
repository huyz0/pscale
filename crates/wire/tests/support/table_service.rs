//! The engine and helpers `tests/connection.rs` drives `Connection` with.

#![allow(dead_code)]
use std::io;

use pscale_wire::rows::Batch;
use pscale_wire::scram::Verifier;
use pscale_wire::startup::Startup;
use pscale_wire::testkit::{CountingRandom, ROWS, Table, message, messages, now, startup_message};
use pscale_wire::{
    CancelFlag, Config, Connection, Field, Flow, Format, Out, Output, Params, PgError, Progress,
    Service, Session, StatementDesc, Transport, TxStatus,
};

/// Statements: `big` (three batches of the benchmark table), `fail` (one
/// batch, then an error), anything else one empty `SELECT 0`.
pub struct TableService(pub Table);

pub struct TableSession<'t>(&'t Table, CancelFlag);

#[derive(Clone, Copy)]
pub enum Stmt {
    Big,
    Fail,
    Other,
}

pub fn fields() -> Vec<Field> {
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
        _pid: u32,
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

    fn error_sent(&mut self) {}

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

pub fn stmt(sql: &str) -> Stmt {
    match sql {
        "big" => Stmt::Big,
        "fail" => Stmt::Fail,
        _ => Stmt::Other,
    }
}

/// Records each write separately, so a test sees where output was flushed.
#[derive(Default)]
pub struct Writes(pub Vec<Vec<u8>>);

impl Transport for Writes {
    async fn send(&mut self, out: &mut Out) -> io::Result<()> {
        self.0.push(out.bytes().to_vec());
        Ok(())
    }
}

/// A transport whose writes fail.
pub struct Broken;

impl Transport for Broken {
    async fn send(&mut self, _: &mut Out) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "gone"))
    }
}

pub fn service() -> &'static TableService {
    Box::leak(Box::new(TableService(Table::default())))
}

pub fn config(max: usize) -> Config {
    Config {
        max_message_bytes: max,
        pid: 1,
        key: 2,
    }
}

/// A connection after startup and a SCRAM login with one iteration.
pub fn ready(svc: &'static TableService, max: usize) -> Connection<&'static TableService> {
    ready_with(svc, max, CancelFlag::new())
}

pub fn ready_with(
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

pub fn query(sql: &str) -> Vec<u8> {
    let mut b = sql.as_bytes().to_vec();
    b.push(0);
    message(b'Q', &b)
}

pub fn tags(writes: &Writes) -> Vec<u8> {
    messages(&writes.0.concat()).iter().map(|m| m.0).collect()
}
