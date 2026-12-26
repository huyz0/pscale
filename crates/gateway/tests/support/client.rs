//! A client that shows every backend message as one line, for a server that wants SCRAM or no
//! password. No test uses all of it.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use pscale_crypto::{hmac_sha256, pbkdf2_hmac_sha256, sha256};
use pscale_wire::scram::{base64_decode, base64_encode};

pub struct Client {
    stream: TcpStream,
    addr: String,
    buf: Vec<u8>,
    key: [u8; 8],
    closed: bool,
    /// The settings the server reported when the session began, in its order.
    pub told: Vec<String>,
    /// What each coming `COPY FROM STDIN` is sent once the server asks for it; one that finds
    /// nothing here is told that there is no data.
    pub copied: VecDeque<Vec<u8>>,
}

pub fn message(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut m = vec![tag];
    m.extend_from_slice(&(body.len() as u32 + 4).to_be_bytes());
    m.extend_from_slice(body);
    m
}

impl Client {
    /// Logs in as `postgres`; an error of the server is the message it sent.
    pub fn login(addr: &str, options: &[(&str, &str)]) -> Result<Client, String> {
        let stream = TcpStream::connect(addr).expect("connects");
        stream.set_nodelay(true).unwrap();
        let mut c = Client {
            stream,
            addr: addr.into(),
            buf: Vec::new(),
            key: [0; 8],
            closed: false,
            told: Vec::new(),
            copied: VecDeque::new(),
        };
        let mut body = 196_608u32.to_be_bytes().to_vec();
        for (k, v) in [("user", "postgres")].iter().chain(options) {
            for s in [k, v] {
                body.extend_from_slice(s.as_bytes());
                body.push(0);
            }
        }
        body.push(0);
        let mut m = (body.len() as u32 + 4).to_be_bytes().to_vec();
        m.extend_from_slice(&body);
        c.raw(&m);
        loop {
            let (tag, body) = c.message().ok_or("closed")?;
            match tag {
                b'E' => return Err(describe(tag, &body)),
                b'K' => c.key.copy_from_slice(&body[..8]),
                b'R' if i32_at(&body, 0) == 10 => c.scram("secret"),
                b'S' => c.told.push(describe(tag, &body)),
                b'Z' => return Ok(c),
                _ => {}
            }
        }
    }

    fn scram(&mut self, password: &str) {
        let bare = "n=,r=rOprNGfwEbeRWgbNEkqO";
        let first = format!("n,,{bare}");
        let mut b = b"SCRAM-SHA-256\0".to_vec();
        b.extend_from_slice(&(first.len() as i32).to_be_bytes());
        b.extend_from_slice(first.as_bytes());
        self.send(b'p', &b);
        let (_, body) = self.message().expect("SASLContinue");
        let server = String::from_utf8(body[4..].to_vec()).unwrap();
        let attr = |k: &str| {
            let mut parts = server.split(',');
            parts.find_map(|p| p.strip_prefix(k)).unwrap().to_owned()
        };
        let salt = base64_decode(attr("s=").as_bytes()).unwrap();
        let rounds = attr("i=").parse::<u32>().unwrap().try_into().unwrap();
        let salted = pbkdf2_hmac_sha256(password.as_bytes(), &salt, rounds);
        let key = hmac_sha256(&salted, b"Client Key");
        let last = format!("c=biws,r={}", attr("r="));
        let auth = format!("{bare},{server},{last}");
        let sig = hmac_sha256(&sha256(&key), auth.as_bytes());
        let proof: Vec<u8> = key.iter().zip(sig).map(|(a, b)| a ^ b).collect();
        let last = format!("{last},p={}", base64_encode(&proof));
        self.send(b'p', last.as_bytes());
    }

    pub fn raw(&mut self, bytes: &[u8]) {
        // A server that already closed may refuse it; the next read shows the close.
        let _ = self.stream.write_all(bytes);
    }

    pub fn send(&mut self, tag: u8, body: &[u8]) {
        self.raw(&message(tag, body));
    }

    /// Reads until `n` bytes are there; false once the server closed or `wait` passed.
    fn fill(&mut self, n: usize, wait: Duration) -> bool {
        self.stream.set_read_timeout(Some(wait)).unwrap();
        let mut chunk = [0u8; 65_536];
        while self.buf.len() < n {
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    self.closed = true;
                    return false;
                }
                Err(e) => {
                    self.closed |= e.kind() == std::io::ErrorKind::ConnectionReset;
                    return false;
                }
                Ok(k) => self.buf.extend_from_slice(&chunk[..k]),
            }
        }
        true
    }

    /// Whether the server answers anything within `wait`.
    pub fn answers(&mut self, wait: Duration) -> bool {
        self.fill(1, wait)
    }

    pub fn message(&mut self) -> Option<(u8, Vec<u8>)> {
        // A nested loop over 50 million pairs takes 7 s without a load, before it is counted for coverage.
        const LONG: Duration = Duration::from_secs(90);
        if !self.fill(5, LONG) {
            return None;
        }
        let len = i32_at(&self.buf, 1) as usize;
        if !self.fill(1 + len, LONG) {
            return None;
        }
        let tag = self.buf[0];
        let body = self.buf[5..=len].to_vec();
        self.buf.drain(..=len);
        Some((tag, body))
    }

    /// Reads up to the next `ReadyForQuery` at little cost for each message; an error ends the
    /// program.
    pub fn skip_to_ready(&mut self) {
        let mut at = 0;
        loop {
            while self.buf.len() - at >= 5 {
                let end = at + 1 + i32_at(&self.buf, at + 1) as usize;
                if self.buf.len() < end {
                    break;
                }
                let tag = self.buf[at];
                assert!(tag != b'E', "{}", text(&self.buf[at + 5..end]));
                at = end;
                if tag == b'Z' {
                    self.buf.drain(..at);
                    return;
                }
            }
            self.buf.drain(..at);
            at = 0;
            let n = self.buf.len() + 1;
            assert!(self.fill(n, Duration::from_secs(20)), "no answer");
        }
    }

    /// The messages up to the next `ReadyForQuery`, one a line; `closed` if there is none.
    pub fn until_ready(&mut self) -> Vec<String> {
        let mut lines = Vec::new();
        loop {
            match self.message() {
                Some((b'G', body)) => match self.copied.pop_front() {
                    Some(messages) => {
                        lines.push(describe(b'G', &body));
                        self.raw(&messages);
                    }
                    None => self.send(b'f', b"no data\0"),
                },
                Some((tag, body)) => lines.push(describe(tag, &body)),
                None => {
                    lines.push(if self.closed { "closed" } else { "no answer" }.into());
                    return lines;
                }
            }
            if lines.last().is_some_and(|l| l.starts_with("ready")) {
                return lines;
            }
        }
    }

    /// A simple query's answer.
    pub fn query(&mut self, sql: &str) -> Vec<String> {
        self.send(b'Q', &[sql.as_bytes(), b"\0"].concat());
        self.until_ready()
    }

    /// Asks the server to cancel what this session runs, and waits until it took the request.
    pub fn cancel(&self) {
        self.cancel_at(&self.addr);
    }

    /// The same through the node at `addr`.
    pub fn cancel_at(&self, addr: &str) {
        let mut s = TcpStream::connect(addr).unwrap();
        let mut b = 16u32.to_be_bytes().to_vec();
        b.extend_from_slice(&80_877_102u32.to_be_bytes());
        b.extend_from_slice(&self.key);
        s.write_all(&b).unwrap();
        let _ = s.read(&mut [0]);
    }
}

fn i16_at(b: &[u8], at: usize) -> i16 {
    i16::from_be_bytes([b[at], b[at + 1]])
}

fn i32_at(b: &[u8], at: usize) -> i32 {
    i32::from_be_bytes(b[at..at + 4].try_into().unwrap())
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn shown(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(s) if s.chars().all(|c| !c.is_control()) => s.to_string(),
        _ => b.iter().fold("\\x".into(), |s, x| format!("{s}{x:02x}")),
    }
}

/// One backend message as one line. The table and column a result column came from are left
/// out: this server sends none.
fn describe(tag: u8, b: &[u8]) -> String {
    let strings = || b.split(|c| *c == 0).map(text).collect::<Vec<_>>();
    match tag {
        b'S' => format!("parameter {}", strings()[..2].join("=")),
        b'Z' => format!("ready {}", b[0] as char),
        b'1' => "parsed".into(),
        b'2' => "bound".into(),
        b'3' => "closed statement or portal".into(),
        b'n' => "no data".into(),
        b's' => "suspended".into(),
        b'I' => "empty query".into(),
        b'C' => format!("done {}", strings()[0]),
        b't' => {
            let all = (0..i16_at(b, 0) as usize).map(|i| i32_at(b, 2 + 4 * i).to_string());
            format!("parameters {}", all.collect::<Vec<_>>().join(" "))
        }
        b'T' => {
            let mut p = 2;
            let mut out = "columns".to_string();
            for _ in 0..i16_at(b, 0) {
                let end = p + b[p..].iter().position(|c| *c == 0).unwrap();
                let name = text(&b[p..end]);
                let (ty, len) = (i32_at(b, end + 7), i16_at(b, end + 11));
                let (typmod, format) = (i32_at(b, end + 13), i16_at(b, end + 17));
                out += &format!(" {name}:{ty}:{len}:{typmod}:{format}");
                p = end + 19;
            }
            out
        }
        b'D' => {
            let mut p = 2;
            let mut out = Vec::new();
            for _ in 0..i16_at(b, 0) {
                let l = i32_at(b, p);
                p += 4;
                if l < 0 {
                    out.push("null".to_string());
                } else {
                    out.push(shown(&b[p..p + l as usize]));
                    p += l as usize;
                }
            }
            format!("row {}", out.join(" | "))
        }
        b'E' | b'N' => {
            let mut out = if tag == b'E' { "error" } else { "notice" }.to_string();
            for f in b.split(|c| *c == 0).filter(|f| !f.is_empty()) {
                // Where in Postgres's source, the severity a second time, where in its files the
                // row is that it waited for, which of its checks found the dangerous cycle, and
                // the processes of a deadlock.
                let ours = !matches!(f[0], b'F' | b'L' | b'R' | b'V')
                    && !(f[0] == b'W' && f.starts_with(b"Wwhile "))
                    && ![&b"DReason code: "[..], b"DProcess ", b"HSee server log "]
                        .iter()
                        .any(|p| f.starts_with(p));
                if ours {
                    let one_line = text(&f[1..]).replace('\n', "\\n");
                    out += &format!(" | {} {one_line}", f[0] as char);
                }
            }
            out
        }
        b'G' | b'H' => {
            let way = if tag == b'G' { "in" } else { "out" };
            let formats = (0..i16_at(b, 1) as usize).map(|i| i16_at(b, 3 + 2 * i).to_string());
            let formats = formats.collect::<Vec<_>>().join(",");
            format!("copy {way} {} {formats}", b[0])
        }
        b'd' => match std::str::from_utf8(b) {
            Ok(s) if !s.contains('\0') => format!("data {}", s.escape_debug()),
            _ => format!("data {}", shown(b)),
        },
        b'c' => "copied".into(),
        other => format!("{} {}", other as char, shown(b)),
    }
}

/// A table of 1,000 rows, so that joining it four times never ends.
pub fn thousand(c: &mut Client, more: &str) {
    c.query(&format!("create table t (a int primary key, b int{more})"));
    let rows: Vec<String> = (0..1_000).map(|i| format!("({i},{})", i % 7)).collect();
    let sql = format!("insert into t (a, b) values {}", rows.join(","));
    assert_eq!(c.query(&sql)[0], "done INSERT 0 1000");
}

/// `text` with one number, 16384, for the row types of tables, or of arrays of those, that columns
/// have: every server numbers its own.
pub fn numbered(text: &str) -> String {
    let line = |l: &str| {
        let mut parts: Vec<&str> = l.split(':').collect();
        for i in 1..parts.len() * usize::from(l.starts_with("columns ")) {
            let own = parts[i].parse().is_ok_and(|oid: u32| oid >= 16384);
            if own && parts.get(i + 1..i + 3) == Some(&["-1", "-1"]) {
                parts[i] = "16384";
            }
        }
        parts.join(":")
    };
    text.split('\n').map(line).collect::<Vec<_>>().join("\n")
}
