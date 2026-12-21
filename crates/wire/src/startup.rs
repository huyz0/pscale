//! The untagged first packets: `StartupMessage`, `SSLRequest`,
//! `GSSENCRequest` and `CancelRequest`, decoded as Postgres 17's
//! `ProcessStartupPacket` reads them. Ported in shape from `pgprox-proto`'s
//! `startup.rs` (OQ-51).

use std::borrow::Cow;

use crate::error::{PgError, code};
use crate::read::Reader;

/// `SSLRequest`'s code, 1234.5679.
pub const SSL_REQUEST: u32 = 80_877_103;
/// `GSSENCRequest`'s code, 1234.5680.
pub const GSSENC_REQUEST: u32 = 80_877_104;
/// `CancelRequest`'s code, 1234.5678.
pub const CANCEL_REQUEST: u32 = 80_877_102;
/// The largest startup packet body Postgres reads (`MAX_STARTUP_PACKET_LENGTH`).
pub const MAX_STARTUP_BODY: usize = 10_000;
/// The newest protocol minor version served: Postgres 17 serves 3.0.
pub const NEWEST_MINOR: u16 = 0;

/// Postgres's `pg_clean_ascii`: every byte outside printable ASCII written
/// as `\xNN`. It cleans `application_name` and `cluster_name`, and here any
/// startup value that is not UTF-8 (a role or database so named never exists).
pub fn clean_ascii(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len());
    for &b in bytes {
        if (32..=126).contains(&b) {
            s.push(char::from(b));
        } else {
            s.push_str(&format!("\\x{b:02x}"));
        }
    }
    s
}

/// The parameters Postgres 17 reports in `ParameterStatus` after startup,
/// in the order it sends them (its GUC hash order, fixed per release).
pub const REPORTED: [&str; 14] = [
    "in_hot_standby",
    "integer_datetimes",
    "TimeZone",
    "IntervalStyle",
    "is_superuser",
    "application_name",
    "default_transaction_read_only",
    "scram_iterations",
    "DateStyle",
    "standard_conforming_strings",
    "session_authorization",
    "client_encoding",
    "server_version",
    "server_encoding",
];

/// A decoded startup message.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Startup {
    /// The protocol minor version asked for.
    pub minor: u16,
    /// The role name.
    pub user: String,
    /// The database, the user name when absent.
    pub database: String,
    /// Every other parameter, in the order sent (`options` and `application_name` included).
    pub params: Vec<(String, String)>,
    /// `_pq_.` protocol options, none of which this server recognises.
    pub protocol_options: Vec<String>,
}

impl Startup {
    /// The value of parameter `name`, if sent.
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// What the first packet asks for.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Packet {
    /// Start a session.
    Startup(Startup),
    /// Negotiate TLS before the startup message.
    Ssl,
    /// Negotiate GSSAPI encryption before the startup message.
    GssEnc,
    /// Cancel the statement of the session with this process id and key.
    Cancel {
        /// The target's process id.
        pid: u32,
        /// The target's secret key.
        key: u32,
    },
}

/// Why a packet was refused: a `FATAL` to send, or a silent close.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// Send this `FATAL` and close.
    Fatal(PgError),
    /// Close without a reply, as Postgres does for a bad length.
    Close,
    /// Send this `FATAL` in the protocol 2 format a pre-3.0 client reads, and close.
    FatalV2(PgError),
}

fn layout() -> Refusal {
    Refusal::Fatal(PgError::fatal(
        code::PROTOCOL_VIOLATION,
        "invalid startup packet layout: expected terminator as last byte",
    ))
}

/// Decodes a startup packet body (the bytes after its length).
pub fn decode(body: &[u8]) -> Result<Packet, Refusal> {
    let mut r = Reader::new(body);
    let version = r.u32().map_err(|_| Refusal::Close)?;
    match version {
        SSL_REQUEST => return Ok(Packet::Ssl),
        GSSENC_REQUEST => return Ok(Packet::GssEnc),
        CANCEL_REQUEST => {
            let pid = r.u32().map_err(|_| Refusal::Close)?;
            let key = r.u32().map_err(|_| Refusal::Close)?;
            return Ok(Packet::Cancel { pid, key });
        }
        _ => {}
    }
    let (major, minor) = ((version >> 16) as u16, version as u16);
    if major != 3 {
        let e = PgError::fatal(
            code::FEATURE_NOT_SUPPORTED,
            format!(
                "unsupported frontend protocol {major}.{minor}: server supports 3.0 to 3.{NEWEST_MINOR}"
            ),
        );
        return Err(if major < 3 {
            Refusal::FatalV2(e)
        } else {
            Refusal::Fatal(e)
        });
    }
    let mut s = Startup {
        minor,
        ..Startup::default()
    };
    let mut database = None;
    loop {
        let name = r.cstr().map_err(|_| layout())?;
        if name.is_empty() {
            break;
        }
        // Postgres takes values as bytes; one that is not UTF-8 arrives with
        // those bytes written `\xNN`, as `pg_clean_ascii` writes them.
        let raw = r.cbytes().map_err(|_| layout())?;
        let value = match std::str::from_utf8(raw) {
            Ok(v) => Cow::Borrowed(v),
            Err(_) => Cow::Owned(clean_ascii(raw)),
        };
        let value = &*value;
        match name {
            "user" => s.user = value.to_owned(),
            "database" => database = Some(value.to_owned()),
            n if n.starts_with("_pq_.") => s.protocol_options.push(n.to_owned()),
            n => s.params.push((n.to_owned(), value.to_owned())),
        }
    }
    if !r.is_empty() {
        return Err(layout());
    }
    if s.user.is_empty() {
        return Err(Refusal::Fatal(PgError::fatal(
            code::INVALID_AUTHORIZATION,
            "no PostgreSQL user name specified in startup packet",
        )));
    }
    s.database = match database {
        Some(d) if !d.is_empty() => d,
        _ => s.user.clone(),
    };
    Ok(Packet::Startup(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(version: u32, pairs: &[(&str, &str)]) -> Vec<u8> {
        let mut b = version.to_be_bytes().to_vec();
        for (n, v) in pairs {
            b.extend_from_slice(n.as_bytes());
            b.push(0);
            b.extend_from_slice(v.as_bytes());
            b.push(0);
        }
        b.push(0);
        b
    }

    #[test]
    fn decodes_user_database_params_and_protocol_options() {
        let b = body(
            0x0003_0002,
            &[
                ("user", "u"),
                ("application_name", "a"),
                ("_pq_.x", "1"),
                ("database", "d"),
            ],
        );
        let Ok(Packet::Startup(s)) = decode(&b) else {
            panic!()
        };
        assert_eq!(
            (s.minor, s.user.as_str(), s.database.as_str()),
            (2, "u", "d")
        );
        assert_eq!(s.param("application_name"), Some("a"));
        assert_eq!(s.param("nope"), None);
        assert_eq!(s.protocol_options, ["_pq_.x"]);
        let Ok(Packet::Startup(s)) = decode(&body(0x0003_0000, &[("user", "u")])) else {
            panic!()
        };
        assert_eq!(s.database, "u");
    }

    #[test]
    fn an_absent_or_empty_database_is_the_user_name() {
        for pairs in [&[("user", "u")][..], &[("user", "u"), ("database", "")]] {
            let Ok(Packet::Startup(s)) = decode(&body(0x0003_0000, pairs)) else {
                panic!()
            };
            assert_eq!(s.database, "u");
        }
    }

    #[test]
    fn decodes_the_request_codes() {
        assert_eq!(decode(&SSL_REQUEST.to_be_bytes()), Ok(Packet::Ssl));
        assert_eq!(decode(&GSSENC_REQUEST.to_be_bytes()), Ok(Packet::GssEnc));
        let mut c = CANCEL_REQUEST.to_be_bytes().to_vec();
        c.extend_from_slice(&[0, 0, 0, 5, 0, 0, 0, 6]);
        assert_eq!(decode(&c), Ok(Packet::Cancel { pid: 5, key: 6 }));
        assert_eq!(decode(&c[..6]), Err(Refusal::Close));
        assert_eq!(decode(&c[..10]), Err(Refusal::Close));
        assert_eq!(decode(&[0, 3]), Err(Refusal::Close));
    }

    #[test]
    fn refuses_as_postgres_does() {
        let fatal = |b: &[u8]| match decode(b) {
            Err(Refusal::Fatal(e)) => (e.sqlstate().to_owned(), e.message.into_owned()),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            fatal(&body(0x0004_0001, &[("user", "u")])),
            (
                "0A000".into(),
                "unsupported frontend protocol 4.1: server supports 3.0 to 3.0".into()
            )
        );
        let Err(Refusal::FatalV2(e)) = decode(&body(0x0002_0000, &[("user", "u")])) else {
            panic!()
        };
        assert_eq!(
            e.message,
            "unsupported frontend protocol 2.0: server supports 3.0 to 3.0"
        );
        assert_eq!(fatal(&body(0x0003_0000, &[("database", "d")])).0, "28000");
        let mut b = body(0x0003_0000, &[("user", "u")]);
        b.push(b'x');
        assert_eq!(fatal(&b).0, "08P01");
        assert_eq!(fatal(&[0, 3, 0, 0, b'u']).0, "08P01");
        assert_eq!(fatal(&[0, 3, 0, 0, b'u', 0, b'v']).0, "08P01");
    }
}
