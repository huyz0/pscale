//! Frontend messages, client to server: the frame header and each message's
//! fields, decoded as Postgres 17's `SocketBackend` and `exec_*_message` read
//! them, with the same limits and the same errors. Ported in shape from
//! `pgprox-proto`'s `frame.rs` and `frontend.rs` (OQ-51); decoding borrows
//! from the input buffer and never allocates.

use crate::engine::Format;
use crate::error::{PgError, code};
use crate::read::{FieldError, Reader};

/// Postgres's limit for the message types that carry no SQL or data
/// (`PQ_SMALL_MESSAGE_LIMIT`).
pub const SMALL_LIMIT: usize = 10_000;

/// What a frame header says, or why the connection must end.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Header {
    /// Not enough bytes for a header yet.
    Partial,
    /// A frame of `tag` whose body is `len` bytes.
    Frame {
        /// The message type.
        tag: u8,
        /// The body length, without the length field.
        len: usize,
    },
    /// An unknown type: Postgres sends this `FATAL` and closes.
    Unknown(PgError),
    /// A length out of bounds: Postgres closes with no reply.
    BadLength,
}

/// Reads the header at the front of `buf`. `max_large` bounds the message
/// types that carry SQL or data; the others are bounded by [`SMALL_LIMIT`].
pub fn header(buf: &[u8], max_large: usize) -> Header {
    let Some(&tag) = buf.first() else {
        return Header::Partial;
    };
    let limit = match tag {
        b'Q' | b'F' | b'P' | b'B' | b'd' => max_large,
        b'X' | b'C' | b'D' | b'E' | b'H' | b'S' | b'c' | b'f' => SMALL_LIMIT,
        other => {
            return Header::Unknown(PgError::fatal(
                code::PROTOCOL_VIOLATION,
                format!("invalid frontend message type {other}"),
            ));
        }
    };
    let Some(len) = buf.get(1..5) else {
        return Header::Partial;
    };
    let len = u32::from_be_bytes([len[0], len[1], len[2], len[3]]) as usize;
    if len < 4 || len > limit {
        return Header::BadLength;
    }
    Header::Frame { tag, len: len - 4 }
}

/// True for the message types of the extended protocol, after whose errors
/// input is discarded up to `Sync`.
pub fn is_extended(tag: u8) -> bool {
    matches!(tag, b'P' | b'B' | b'D' | b'E' | b'C' | b'H')
}

/// `Describe` and `Close` name a statement or a portal.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    /// `S`.
    Statement,
    /// `P`.
    Portal,
}

/// A decoded frontend message, borrowing from the frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Msg<'a> {
    /// `Q`.
    Query(&'a str),
    /// `P`.
    Parse {
        /// Statement name, empty for the unnamed statement.
        name: &'a str,
        /// The SQL.
        sql: &'a str,
        /// The declared parameter types, four big-endian bytes each.
        types: &'a [u8],
    },
    /// `B`: the names; the rest is read by [`bind_body`] once the statement is found.
    Bind {
        /// Portal name.
        portal: &'a str,
        /// Statement name.
        statement: &'a str,
        /// The formats, values and result formats, unread.
        rest: &'a [u8],
    },
    /// `D`.
    Describe(Target, &'a str),
    /// `E`.
    Execute {
        /// Portal name.
        portal: &'a str,
        /// Row limit; zero or less means all.
        max_rows: i32,
    },
    /// `C`.
    Close(Target, &'a str),
    /// `S`.
    Sync,
    /// `H`.
    Flush,
    /// `X`.
    Terminate,
    /// `d`, `c` or `f` outside a COPY: Postgres ignores them.
    CopyIgnored,
    /// `F`, a fast-path function call.
    FunctionCall,
}

fn field_error(e: FieldError) -> PgError {
    let message = match e {
        FieldError::Truncated | FieldError::Negative => "insufficient data left in message",
        FieldError::Unterminated => "invalid string in message",
        FieldError::NotUtf8 => {
            return PgError::error(
                code::BAD_ENCODING,
                "invalid byte sequence for encoding \"UTF8\"",
            );
        }
    };
    PgError::error(code::PROTOCOL_VIOLATION, message)
}

fn end(r: &Reader<'_>) -> Result<(), PgError> {
    if r.is_empty() {
        Ok(())
    } else {
        Err(PgError::error(
            code::PROTOCOL_VIOLATION,
            "invalid message format",
        ))
    }
}

fn target(byte: u8, what: &str) -> Result<Target, PgError> {
    match byte {
        b'S' => Ok(Target::Statement),
        b'P' => Ok(Target::Portal),
        other => Err(PgError::error(
            code::PROTOCOL_VIOLATION,
            format!("invalid {what} message subtype {other}"),
        )),
    }
}

/// The message of a `CopyFail`.
pub fn copy_fail(body: &[u8]) -> Result<&str, PgError> {
    let mut r = Reader::new(body);
    let message = r.cstr().map_err(field_error)?;
    end(&r)?;
    Ok(message)
}

/// Decodes the body of a frame whose header [`header`] accepted.
pub fn decode(tag: u8, body: &[u8]) -> Result<Msg<'_>, PgError> {
    let mut r = Reader::new(body);
    let msg = match tag {
        b'Q' => Msg::Query(r.cstr().map_err(field_error)?),
        b'P' => {
            let name = r.cstr().map_err(field_error)?;
            let sql = r.cstr().map_err(field_error)?;
            let n = r.u16().map_err(field_error)? as usize;
            let types = r.bytes(4 * n).map_err(field_error)?;
            Msg::Parse { name, sql, types }
        }
        b'B' => {
            let portal = r.cstr().map_err(field_error)?;
            let statement = r.cstr().map_err(field_error)?;
            return Ok(Msg::Bind {
                portal,
                statement,
                rest: r.rest(),
            });
        }
        b'D' | b'C' => {
            let kind = r.u8().map_err(field_error)?;
            let t = target(kind, if tag == b'D' { "DESCRIBE" } else { "CLOSE" })?;
            let name = r.cstr().map_err(field_error)?;
            if tag == b'D' {
                Msg::Describe(t, name)
            } else {
                Msg::Close(t, name)
            }
        }
        b'E' => {
            let portal = r.cstr().map_err(field_error)?;
            let max_rows = r.i32().map_err(field_error)?;
            Msg::Execute { portal, max_rows }
        }
        b'S' => Msg::Sync,
        b'H' => Msg::Flush,
        b'X' => Msg::Terminate,
        b'F' => return Ok(Msg::FunctionCall),
        _ => return Ok(Msg::CopyIgnored),
    };
    end(&r)?;
    Ok(msg)
}

/// The rest of a `Bind`, validated: every length inside the body, every
/// format code known, and the counts consistent with each other.
#[derive(Clone, Copy, Debug)]
pub struct BindBody<'a> {
    /// Parameter format codes, two bytes each.
    pub formats: &'a [u8],
    /// The number of parameters.
    pub count: usize,
    /// The parameter values: a length and bytes each.
    pub values: &'a [u8],
    /// Result format codes, two bytes each.
    pub result_formats: &'a [u8],
}

/// Reads a `Bind`'s formats and values for a statement of `expected` parameters.
pub fn bind_body<'a>(
    rest: &'a [u8],
    portal: &str,
    statement: &str,
    expected: usize,
) -> Result<BindBody<'a>, PgError> {
    let mut r = Reader::new(rest);
    let nformats = r.u16().map_err(field_error)? as usize;
    let formats = r.bytes(2 * nformats).map_err(field_error)?;
    let count = r.u16().map_err(field_error)? as usize;
    if nformats > 1 && nformats != count {
        return Err(PgError::error(
            code::PROTOCOL_VIOLATION,
            format!("bind message has {nformats} parameter formats but {count} parameters"),
        ));
    }
    if count != expected {
        return Err(PgError::error(
            code::PROTOCOL_VIOLATION,
            format!(
                "bind message supplies {count} parameters, but prepared statement \"{statement}\" requires {expected}"
            ),
        ));
    }
    let start = r.rest();
    for _ in 0..count {
        let len = r.i32().map_err(field_error)?;
        if len != -1 {
            let len = usize::try_from(len).map_err(|_| field_error(FieldError::Truncated))?;
            r.bytes(len).map_err(field_error)?;
        }
    }
    let values = &start[..start.len() - r.rest().len()];
    let nresult = r.u16().map_err(field_error)? as usize;
    let result_formats = r.bytes(2 * nresult).map_err(field_error)?;
    end(&r)?;
    // Each parameter's code is checked as Postgres converts it, so codes no
    // parameter uses are never checked.
    for i in 0..count {
        let c = match nformats {
            0 => 0,
            1 => i16::from_be_bytes([formats[0], formats[1]]),
            _ => i16::from_be_bytes([formats[2 * i], formats[2 * i + 1]]),
        };
        if Format::from_code(c).is_none() {
            let place = if portal.is_empty() {
                format!("unnamed portal parameter ${}", i + 1)
            } else {
                format!("portal \"{portal}\" parameter ${}", i + 1)
            };
            return Err(
                PgError::error(*b"22023", format!("unsupported format code: {c}"))
                    .with_context(place),
            );
        }
    }
    Ok(BindBody {
        formats,
        count,
        values,
        result_formats,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut f = vec![tag];
        f.extend_from_slice(&((body.len() + 4) as u32).to_be_bytes());
        f.extend_from_slice(body);
        f
    }

    #[test]
    fn header_bounds_each_type_as_postgres_does() {
        assert_eq!(header(&[], 100), Header::Partial);
        assert_eq!(header(b"Q\0\0", 100), Header::Partial);
        assert_eq!(
            header(&frame(b'Q', b"x\0"), 100),
            Header::Frame { tag: b'Q', len: 2 }
        );
        assert_eq!(header(b"Q\0\0\0\x03", 100), Header::BadLength);
        assert_eq!(header(b"Q\0\0\0\x65", 100), Header::BadLength);
        assert_eq!(
            header(b"Q\0\0\0\x64", 100),
            Header::Frame { tag: b'Q', len: 96 }
        );
        assert_eq!(
            header(b"S\0\0\x27\x10", 1 << 30),
            Header::Frame {
                tag: b'S',
                len: 9_996
            }
        );
        assert_eq!(header(b"S\0\0\x27\x11", 1 << 30), Header::BadLength);
        match header(b"p\0\0\0\x04", 100) {
            Header::Unknown(e) => assert_eq!(e.message, "invalid frontend message type 112"),
            other => panic!("{other:?}"),
        }
        assert!(is_extended(b'E') && !is_extended(b'S') && !is_extended(b'Q'));
    }

    #[test]
    fn decodes_every_message() {
        assert_eq!(decode(b'Q', b"select 1\0"), Ok(Msg::Query("select 1")));
        let p = b"s\0select $1\0\0\x01\0\0\0\x17";
        assert_eq!(
            decode(b'P', p),
            Ok(Msg::Parse {
                name: "s",
                sql: "select $1",
                types: &[0, 0, 0, 23]
            })
        );
        assert_eq!(
            decode(b'D', b"Ss\0"),
            Ok(Msg::Describe(Target::Statement, "s"))
        );
        assert_eq!(decode(b'C', b"Pp\0"), Ok(Msg::Close(Target::Portal, "p")));
        assert_eq!(
            decode(b'E', b"\0\0\0\0\x05"),
            Ok(Msg::Execute {
                portal: "",
                max_rows: 5
            })
        );
        assert_eq!(decode(b'S', b""), Ok(Msg::Sync));
        assert_eq!(decode(b'H', b""), Ok(Msg::Flush));
        assert_eq!(decode(b'X', b""), Ok(Msg::Terminate));
        assert_eq!(decode(b'F', b"junk"), Ok(Msg::FunctionCall));
        assert_eq!(decode(b'd', b"junk"), Ok(Msg::CopyIgnored));
        assert_eq!(
            decode(b'B', b"p\0s\0rest"),
            Ok(Msg::Bind {
                portal: "p",
                statement: "s",
                rest: b"rest"
            })
        );
    }

    #[test]
    fn malformed_bodies_get_postgres_errors() {
        let msg = |tag, body: &[u8]| decode(tag, body).unwrap_err().message.into_owned();
        assert_eq!(msg(b'Q', b"abc"), "invalid string in message");
        assert_eq!(msg(b'Q', b"a\0b"), "invalid message format");
        assert_eq!(msg(b'S', b"x"), "invalid message format");
        assert_eq!(msg(b'E', b"\0\0"), "insufficient data left in message");
        assert_eq!(msg(b'D', b"Xs\0"), "invalid DESCRIBE message subtype 88");
        assert_eq!(msg(b'C', b"Xs\0"), "invalid CLOSE message subtype 88");
        assert_eq!(msg(b'D', b""), "insufficient data left in message");
        assert_eq!(decode(b'Q', b"\xc3\x28\0").unwrap_err().sqlstate(), "22021");
        assert_eq!(
            msg(b'P', b"\0q\0\0\x02\0\0\0\x17"),
            "insufficient data left in message"
        );
    }

    fn bind(nf: &[i16], params: &[Option<&[u8]>], rf: &[i16]) -> Vec<u8> {
        let mut b = (nf.len() as u16).to_be_bytes().to_vec();
        nf.iter()
            .for_each(|f| b.extend_from_slice(&f.to_be_bytes()));
        b.extend_from_slice(&(params.len() as u16).to_be_bytes());
        for p in params {
            match p {
                None => b.extend_from_slice(&(-1i32).to_be_bytes()),
                Some(v) => {
                    b.extend_from_slice(&(v.len() as i32).to_be_bytes());
                    b.extend_from_slice(v);
                }
            }
        }
        b.extend_from_slice(&(rf.len() as u16).to_be_bytes());
        rf.iter()
            .for_each(|f| b.extend_from_slice(&f.to_be_bytes()));
        b
    }

    #[test]
    fn bind_body_validates_counts_lengths_and_codes() {
        let b = bind(&[1], &[Some(b"ab"), None], &[0, 1]);
        let body = bind_body(&b, "", "s", 2).unwrap();
        assert_eq!(
            (body.count, body.formats, body.result_formats),
            (2, &[0, 1][..], &[0, 0, 0, 1][..])
        );
        assert_eq!(body.values.len(), 4 + 2 + 4);
        let err = |b: &[u8], n| bind_body(b, "", "s", n).unwrap_err();
        assert_eq!(
            err(&bind(&[0, 0], &[None], &[]), 1).message,
            "bind message has 2 parameter formats but 1 parameters"
        );
        assert_eq!(
            err(&bind(&[], &[None], &[]), 2).message,
            "bind message supplies 1 parameters, but prepared statement \"s\" requires 2"
        );
        assert_eq!(
            bind_body(&bind(&[], &[], &[]), "", "", 1)
                .unwrap_err()
                .message,
            "bind message supplies 0 parameters, but prepared statement \"\" requires 1"
        );
        let e = err(&bind(&[2], &[None], &[]), 1);
        assert_eq!(
            (e.sqlstate(), e.context.as_deref()),
            ("22023", Some("unnamed portal parameter $1"))
        );
        let e = bind_body(&bind(&[0, 9], &[None, None], &[]), "p", "s", 2).unwrap_err();
        assert_eq!(e.message, "unsupported format code: 9");
        assert_eq!(e.context.as_deref(), Some("portal \"p\" parameter $2"));
        // Codes no parameter uses, and result codes, are not checked here.
        assert!(bind_body(&bind(&[5], &[], &[7]), "", "s", 0).is_ok());
        assert_eq!(
            bind_body(&bind(&[], &[Some(b"1")], &[]), "", "s", 1)
                .unwrap()
                .count,
            1
        );
        let mut short = bind(&[], &[Some(b"abc")], &[]);
        short.truncate(6);
        assert_eq!(err(&short, 1).message, "insufficient data left in message");
        let mut neg = bind(&[], &[None], &[]);
        neg[4..8].copy_from_slice(&(-2i32).to_be_bytes());
        assert_eq!(err(&neg, 1).message, "insufficient data left in message");
        let mut extra = bind(&[], &[], &[]);
        extra.push(0);
        assert_eq!(err(&extra, 0).message, "invalid message format");
    }
}
