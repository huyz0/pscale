//! The Postgres 17 oracle (AC-1 to AC-10, AC-12, AC-13): each conversation
//! below is a fixed script of client messages. Recorded once against a live
//! Postgres 17 (`scripts/wire-oracle.sh --record`), its replies are kept as a
//! normalised transcript in `tests/oracle/<name>.txt`; this test replays the
//! script against `pscale-wire` with the test engine and requires the same
//! transcript. Normalised away: the backend key, the SCRAM nonces and
//! signatures, and the error fields that name Postgres's source (`F`, `L`,
//! `R`). `PSCALE_WIRE_ORACLE_ADDR` points the same test at a live server.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::Duration;

use pscale_crypto::{hmac_sha256, pbkdf2_hmac_sha256, sha256};
use pscale_wire::Server;
use pscale_wire::scram::{base64_decode, base64_encode};
use pscale_wire::testkit::{PipelineService, ScriptService};

#[path = "support/conversations.rs"]
mod conversations;
use conversations::{Act, Until, conversations, pipeline_conversations};

/// Frontend message builders.
pub mod fe {
    /// A tagged message with its length.
    pub fn msg(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut m = vec![tag];
        m.extend_from_slice(&((body.len() + 4) as u32).to_be_bytes());
        m.extend_from_slice(body);
        m
    }

    /// A NUL-terminated string.
    pub fn cstr(s: &str) -> Vec<u8> {
        let mut v = s.as_bytes().to_vec();
        v.push(0);
        v
    }
}

/// Reads the server's replies off a socket and prints each as one line.
struct Client {
    stream: TcpStream,
    buf: Vec<u8>,
    lines: Vec<String>,
    key: Option<[u8; 8]>,
    closed: bool,
}

impl Client {
    fn connect(addr: &str) -> Self {
        let stream = TcpStream::connect(addr).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream.set_nodelay(true).unwrap();
        Self {
            stream,
            buf: Vec::new(),
            lines: Vec::new(),
            key: None,
            closed: false,
        }
    }

    fn send(&mut self, bytes: &[u8]) {
        // A server that already closed may refuse the write; the transcript shows the close.
        let _ = self.stream.write_all(bytes);
    }

    fn fill(&mut self, n: usize) -> bool {
        while self.buf.len() < n {
            let mut chunk = [0u8; 8192];
            match self.stream.read(&mut chunk) {
                Ok(0) | Err(_) => return false,
                Ok(k) => self.buf.extend_from_slice(&chunk[..k]),
            }
        }
        true
    }

    fn byte(&mut self) {
        if self.fill(1) {
            let b = self.buf.remove(0);
            self.lines.push(format!("< byte {}", b as char));
        } else {
            self.close_line();
        }
    }

    fn close_line(&mut self) {
        if !self.closed {
            self.lines.push("< (closed)".into());
            self.closed = true;
        }
    }

    /// One backend message, or `None` once the server closed.
    fn message(&mut self) -> Option<(u8, Vec<u8>)> {
        if !self.fill(5) {
            self.close_line();
            return None;
        }
        let len = u32::from_be_bytes(self.buf[1..5].try_into().unwrap()) as usize;
        if !self.fill(1 + len) {
            self.close_line();
            return None;
        }
        let tag = self.buf[0];
        let body = self.buf[5..1 + len].to_vec();
        self.buf.drain(..1 + len);
        Some((tag, body))
    }

    fn read_until(&mut self, until: Until) {
        let mut ready = 0;
        let mut count = 0;
        loop {
            let done = match until {
                Until::Ready(n) => ready == n,
                Until::Count(n) => count == n,
                Until::Closed => false,
            };
            if done {
                return;
            }
            let Some((tag, body)) = self.message() else {
                return;
            };
            count += 1;
            if tag == b'Z' {
                ready += 1;
            }
            if tag == b'K' {
                self.key = Some(body[..8].try_into().unwrap());
            }
            let line = describe(tag, &body);
            self.lines.push(line);
        }
    }

    /// The client side of SCRAM-SHA-256, as libpq runs it.
    fn scram(&mut self, password: &str) {
        let body = loop {
            let Some((tag, body)) = self.message() else {
                return;
            };
            self.lines.push(describe(tag, &body));
            match tag {
                b'R' => break body,
                b'E' => return self.read_until(Until::Closed),
                _ => {}
            }
        };
        if body[..4] != 10i32.to_be_bytes() {
            return;
        }
        let client_nonce = "rOprNGfwEbeRWgbNEkqO";
        let first_bare = format!("n=,r={client_nonce}");
        let first = format!("n,,{first_bare}");
        let mut b = fe::cstr("SCRAM-SHA-256");
        b.extend_from_slice(&(first.len() as i32).to_be_bytes());
        b.extend_from_slice(first.as_bytes());
        self.send(&fe::msg(b'p', &b));
        let Some((tag, body)) = self.message() else {
            return;
        };
        self.lines.push(describe(tag, &body));
        if tag != b'R' {
            return self.read_until(Until::Closed);
        }
        let server_first = String::from_utf8(body[4..].to_vec()).unwrap();
        let attr = |k: &str| {
            server_first
                .split(',')
                .find_map(|p| p.strip_prefix(k))
                .unwrap()
                .to_owned()
        };
        let (nonce, salt, iters) = (attr("r="), attr("s="), attr("i=").parse::<u32>().unwrap());
        let salted = pbkdf2_hmac_sha256(
            password.as_bytes(),
            &base64_decode(salt.as_bytes()).unwrap(),
            iters.try_into().unwrap(),
        );
        let client_key = hmac_sha256(&salted, b"Client Key");
        let without_proof = format!("c=biws,r={nonce}");
        let auth = format!("{first_bare},{server_first},{without_proof}");
        let sig = hmac_sha256(&sha256(&client_key), auth.as_bytes());
        let proof: Vec<u8> = client_key.iter().zip(sig).map(|(a, b)| a ^ b).collect();
        let fin = format!("{without_proof},p={}", base64_encode(&proof));
        self.send(&fe::msg(b'p', fin.as_bytes()));
        let Some((tag, body)) = self.message() else {
            return;
        };
        if tag == b'R' && body[..4] == 12i32.to_be_bytes() {
            let server_key = hmac_sha256(&salted, b"Server Key");
            let want = format!(
                "v={}",
                base64_encode(&hmac_sha256(&server_key, auth.as_bytes()))
            );
            assert_eq!(
                &body[4..],
                want.as_bytes(),
                "the server's signature verifies at the client"
            );
        }
        self.lines.push(describe(tag, &body));
    }
}

fn shown(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(s) if s.chars().all(|c| !c.is_control()) => format!("{s:?}"),
        _ => format!(
            "x'{}'",
            b.iter().map(|x| format!("{x:02x}")).collect::<String>()
        ),
    }
}

fn cstrs(b: &[u8]) -> Vec<String> {
    b.split(|&c| c == 0)
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect()
}

fn i16_at(b: &[u8], at: usize) -> i16 {
    i16::from_be_bytes([b[at], b[at + 1]])
}

fn i32_at(b: &[u8], at: usize) -> i32 {
    i32::from_be_bytes(b[at..at + 4].try_into().unwrap())
}

/// One backend message as one transcript line.
fn describe(tag: u8, b: &[u8]) -> String {
    match tag {
        b'R' => match i32_at(b, 0) {
            0 => "< AuthenticationOk".into(),
            10 => format!("< AuthenticationSASL {}", cstrs(&b[4..]).join(" ").trim()),
            11 => "< AuthenticationSASLContinue".into(),
            12 => "< AuthenticationSASLFinal".into(),
            n => format!("< Authentication {n}"),
        },
        b'S' => format!("< ParameterStatus {}", cstrs(b)[..2].join("=")),
        b'K' => "< BackendKeyData".into(),
        b'Z' => format!("< ReadyForQuery {}", b[0] as char),
        b'v' => format!(
            "< NegotiateProtocolVersion {:#x} {}",
            i32_at(b, 0),
            cstrs(&b[8..]).join(" ").trim()
        ),
        b'1' => "< ParseComplete".into(),
        b'2' => "< BindComplete".into(),
        b'3' => "< CloseComplete".into(),
        b'n' => "< NoData".into(),
        b's' => "< PortalSuspended".into(),
        b'I' => "< EmptyQueryResponse".into(),
        b'C' => format!("< CommandComplete {}", cstrs(b)[0]),
        b't' => {
            let n = i16_at(b, 0) as usize;
            let oids: Vec<String> = (0..n).map(|i| i32_at(b, 2 + 4 * i).to_string()).collect();
            format!("< ParameterDescription [{}]", oids.join(","))
        }
        b'T' => {
            let n = i16_at(b, 0) as usize;
            let mut p = 2;
            let mut cols = Vec::new();
            for _ in 0..n {
                let end = p + b[p..].iter().position(|&c| c == 0).unwrap();
                let name = String::from_utf8_lossy(&b[p..end]).into_owned();
                p = end + 1;
                // A table's OID depends on what the database created before.
                let table = match i32_at(b, p) {
                    0 => "0".to_owned(),
                    _ => "rel".to_owned(),
                };
                cols.push(format!(
                    "{name}:{table}:{}:{}:{}:{}:{}",
                    i16_at(b, p + 4),
                    i32_at(b, p + 6),
                    i16_at(b, p + 10),
                    i32_at(b, p + 12),
                    i16_at(b, p + 16)
                ));
                p += 18;
            }
            format!("< RowDescription [{}]", cols.join(", "))
        }
        b'D' => {
            let n = i16_at(b, 0) as usize;
            let mut p = 2;
            let mut vals = Vec::new();
            for _ in 0..n {
                let l = i32_at(b, p);
                p += 4;
                if l < 0 {
                    vals.push("NULL".to_string());
                } else {
                    vals.push(shown(&b[p..p + l as usize]));
                    p += l as usize;
                }
            }
            format!("< DataRow [{}]", vals.join(", "))
        }
        b'E' | b'N' => {
            let mut fields = Vec::new();
            for f in b.split(|&c| c == 0).filter(|f| !f.is_empty()) {
                if !matches!(f[0], b'F' | b'L' | b'R' | b'V') {
                    fields.push(format!(
                        "{}={}",
                        f[0] as char,
                        String::from_utf8_lossy(&f[1..])
                    ));
                }
            }
            let name = if tag == b'E' {
                "ErrorResponse"
            } else {
                "NoticeResponse"
            };
            format!("< {name} {}", fields.join(" | "))
        }
        other => format!("< {} {}", other as char, shown(b)),
    }
}

fn run(addr: &str, acts: &[Act]) -> Vec<String> {
    let mut c = Client::connect(addr);
    for act in acts {
        match act {
            Act::Send(label, bytes) => {
                c.lines.push(format!("> {label}"));
                c.send(bytes);
            }
            Act::Read(until) => c.read_until(*until),
            Act::Byte => c.byte(),
            Act::Scram(password) => c.scram(password),
            Act::CancelFromAnotherConnection { wrong_key } => {
                let mut key = c.key.expect("BackendKeyData before the cancel");
                if *wrong_key {
                    key[7] ^= 1;
                }
                let mut other = Client::connect(addr);
                let mut b = 16u32.to_be_bytes().to_vec();
                b.extend_from_slice(&80_877_102u32.to_be_bytes());
                b.extend_from_slice(&key);
                other.send(&b);
                other.read_until(Until::Closed);
                c.lines.push(format!(
                    "> CancelRequest from another connection ({})",
                    if *wrong_key { "wrong key" } else { "its key" }
                ));
                c.lines
                    .extend(other.lines.iter().map(|l| format!("  other {l}")));
            }
            Act::Raw => {
                let mut all = std::mem::take(&mut c.buf);
                let _ = c.stream.read_to_end(&mut all);
                c.lines.push(format!("< raw {}", shown(&all)));
                c.close_line();
            }
            Act::Pause(ms) => std::thread::sleep(Duration::from_millis(*ms)),
        }
    }
    c.lines
}

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/oracle")
}

fn start_server(pipeline: bool) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    listener.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            if pipeline {
                Server::new(PipelineService::default()).run(listener).await;
            } else {
                let server = Server::new(ScriptService::new(&[("postgres", "secret")]));
                server.run(listener).await;
            }
        });
    });
    addr
}

#[test]
fn transcripts_equal_postgres_17() {
    compare(conversations(), false);
}

/// The `libpq_pipeline` statements, against the pipeline test engine.
#[test]
fn pipeline_transcripts_equal_postgres_17() {
    compare(pipeline_conversations(), true);
}

fn compare(conversations: Vec<(&'static str, Vec<Act>)>, pipeline: bool) {
    let live = std::env::var("PSCALE_WIRE_ORACLE_ADDR").ok();
    let record = std::env::var("PSCALE_WIRE_ORACLE_RECORD").is_ok_and(|v| v == "1");
    let addr = live.clone().unwrap_or_else(|| start_server(pipeline));
    std::fs::create_dir_all(dir()).unwrap();
    let mut failures = Vec::new();
    for (name, acts) in conversations {
        let got = run(&addr, &acts).join("\n") + "\n";
        let path = dir().join(format!("{name}.txt"));
        if record {
            assert!(
                live.is_some(),
                "recording needs PSCALE_WIRE_ORACLE_ADDR naming a Postgres 17"
            );
            std::fs::write(&path, &got).unwrap();
            continue;
        }
        let want = std::fs::read_to_string(&path)
            .unwrap_or_else(|_| panic!("no transcript {}", path.display()));
        if got != want {
            failures.push(format!(
                "--- {name}: Postgres 17\n{want}--- {name}: this server\n{got}"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} transcript(s) differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
