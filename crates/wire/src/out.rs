//! Backend messages, server to client, written into one output buffer.
//!
//! Every message is a tag byte, a big-endian length that counts itself, and a
//! body. The writer reserves the length, writes the body in place and patches
//! the length, so no message is built in a buffer of its own.

use crate::engine::{Field, Format, TxStatus};
use crate::error::PgError;

/// Output is written to the transport once it holds this much.
const FLUSH_AT: usize = 32 << 10;
/// And once this many messages are done with, which the client's node counts until it is told.
const SETTLE_AT: u32 = 4096;

/// The output buffer of one connection.
#[derive(Default, Debug)]
pub struct Out {
    buf: Vec<u8>,
    /// Set by `ReadyForQuery`, an error or a notice: what Postgres flushes
    /// at once. Other output waits for more, a `Flush` or a full buffer.
    urgent: bool,
    /// The status in the `ReadyForQuery` that the buffer ends with.
    ready: Option<TxStatus>,
    /// Changes of what a movable session takes along, not yet sent ([`Portable::apply`]).
    ///
    /// [`Portable::apply`]: crate::Portable::apply
    pub(crate) state: Vec<u8>,
    /// The `Query`s, `Sync`s and `FunctionCall`s that are done with, by a `ReadyForQuery` or
    /// because an error before them made the session skip them.
    pub(crate) settled: u32,
    /// Set by the error after which messages are skipped until `Sync`.
    pub(crate) skipping: bool,
}

impl Out {
    /// An empty buffer with `capacity` bytes reserved.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            buf: Vec::with_capacity(capacity),
            urgent: false,
            ready: None,
            state: Vec::new(),
            settled: 0,
            skipping: false,
        }
    }

    /// The bytes written and not yet taken.
    pub fn bytes(&self) -> &[u8] {
        &self.buf
    }

    /// Bytes written and not yet taken.
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// True when nothing is waiting to be sent.
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// True once something Postgres sends at once has been written.
    pub fn urgent(&self) -> bool {
        self.urgent
    }

    /// Whether it is to be sent before more is written.
    pub(crate) fn is_full(&self) -> bool {
        self.buf.len() + self.state.len() >= FLUSH_AT || self.settled >= SETTLE_AT
    }

    /// The status in the `ReadyForQuery` that it ends with, if it does: a buffer has no other.
    pub fn ready_status(&self) -> Option<TxStatus> {
        self.ready
    }

    /// What changed of a movable session's [`Portable`](crate::Portable) since the last clear.
    pub fn state(&self) -> &[u8] {
        &self.state
    }

    /// How many of the messages that a `ReadyForQuery` answers were done with since the last clear.
    pub fn settled(&self) -> u32 {
        self.settled
    }

    /// Whether messages are skipped until `Sync` from the last error in it on.
    pub fn skipping(&self) -> bool {
        self.skipping
    }

    /// Writes [`Out::state`] behind the messages, for the same.
    pub fn append_state(&mut self) {
        self.buf.extend_from_slice(&self.state);
    }

    /// Writes what is no message for the client, for a [`Transport`](crate::Transport) that wraps
    /// what it sends.
    pub fn append(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Forgets everything written, keeping the allocation.
    pub fn clear(&mut self) {
        self.urgent = false;
        self.ready = None;
        self.state.clear();
        self.settled = 0;
        self.skipping = false;
        self.buf.clear();
    }

    /// The allocation, in bytes.
    pub fn capacity(&self) -> usize {
        self.buf.capacity()
    }

    /// Gives the allocation back down to `cap` bytes when it grew past it.
    pub fn shrink_to(&mut self, cap: usize) {
        if self.buf.capacity() > cap {
            self.buf.shrink_to(cap);
        }
        self.state.shrink_to(cap);
    }

    /// The raw buffer, for the row encoder.
    pub(crate) fn raw(&mut self) -> &mut Vec<u8> {
        &mut self.buf
    }

    /// Opens a message: writes its tag and a length to patch; returns where the length is.
    pub(crate) fn begin(&mut self, tag: u8) -> usize {
        self.buf.push(tag);
        let at = self.buf.len();
        self.buf.extend_from_slice(&[0; 4]);
        at
    }

    /// Closes the message opened at `at` by writing its length.
    pub(crate) fn end(&mut self, at: usize) {
        let len = (self.buf.len() - at) as u32;
        self.buf[at..at + 4].copy_from_slice(&len.to_be_bytes());
    }

    fn i16(&mut self, v: i16) {
        self.buf.extend_from_slice(&v.to_be_bytes());
    }

    fn i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_be_bytes());
    }

    fn cstr(&mut self, s: &[u8]) {
        self.buf.extend_from_slice(s);
        self.buf.push(0);
    }

    fn empty(&mut self, tag: u8) {
        self.buf.extend_from_slice(&[tag, 0, 0, 0, 4]);
    }

    /// `R` with a code and no body: `AuthenticationOk` is code 0.
    pub fn auth(&mut self, code: i32, data: &[u8]) {
        let at = self.begin(b'R');
        self.i32(code);
        self.buf.extend_from_slice(data);
        self.end(at);
    }

    /// `AuthenticationSASL` offering `mechanisms`.
    pub fn auth_sasl(&mut self, mechanisms: &[&str]) {
        let at = self.begin(b'R');
        self.i32(10);
        for m in mechanisms {
            self.cstr(m.as_bytes());
        }
        self.buf.push(0);
        self.end(at);
    }

    /// `S`, one run-time parameter's name and value.
    pub fn parameter_status(&mut self, name: &str, value: &str) {
        let at = self.begin(b'S');
        self.cstr(name.as_bytes());
        self.cstr(value.as_bytes());
        self.end(at);
    }

    /// `K`, the process id and secret key a `CancelRequest` must name.
    pub fn backend_key(&mut self, pid: u32, key: u32) {
        let at = self.begin(b'K');
        self.buf.extend_from_slice(&pid.to_be_bytes());
        self.buf.extend_from_slice(&key.to_be_bytes());
        self.end(at);
    }

    /// `v`, the newest minor version served and the protocol options not recognised.
    pub fn negotiate_protocol(&mut self, newest_minor: u32, unrecognised: &[&str]) {
        let at = self.begin(b'v');
        self.buf
            .extend_from_slice(&((3u32 << 16) | newest_minor).to_be_bytes());
        self.i32(unrecognised.len() as i32);
        for o in unrecognised {
            self.cstr(o.as_bytes());
        }
        self.end(at);
    }

    /// `Z` with the transaction status.
    pub fn ready(&mut self, status: TxStatus) {
        self.urgent = true;
        self.ready = Some(status);
        self.settled += 1;
        self.skipping = false;
        self.buf
            .extend_from_slice(&[b'Z', 0, 0, 0, 5, status as u8]);
    }

    /// `1`, `ParseComplete`.
    pub fn parse_complete(&mut self) {
        self.empty(b'1');
    }

    /// `2`, `BindComplete`.
    pub fn bind_complete(&mut self) {
        self.empty(b'2');
    }

    /// `3`, `CloseComplete`.
    pub fn close_complete(&mut self) {
        self.empty(b'3');
    }

    /// `n`, `NoData`.
    pub fn no_data(&mut self) {
        self.empty(b'n');
    }

    /// `s`, `PortalSuspended`.
    pub fn portal_suspended(&mut self) {
        self.empty(b's');
    }

    /// `I`, `EmptyQueryResponse`.
    pub fn empty_query(&mut self) {
        self.empty(b'I');
    }

    /// `t`, `ParameterDescription`.
    pub fn parameter_description(&mut self, oids: &[u32]) {
        let at = self.begin(b't');
        self.i16(oids.len() as i16);
        for o in oids {
            self.buf.extend_from_slice(&o.to_be_bytes());
        }
        self.end(at);
    }

    /// `T`, `RowDescription`; `formats` holds the codes the client bound: none
    /// (all text), one for all, or one per field, sent as they came.
    pub fn row_description(&mut self, fields: &[Field], formats: &[i16]) {
        let at = self.begin(b'T');
        self.i16(fields.len() as i16);
        for (i, f) in fields.iter().enumerate() {
            self.cstr(f.name.as_bytes());
            self.buf.extend_from_slice(&f.table_oid.to_be_bytes());
            self.i16(f.column);
            self.buf.extend_from_slice(&f.type_oid.to_be_bytes());
            self.i16(f.type_size);
            self.i32(f.type_modifier);
            self.i16(match formats {
                [one] => *one,
                _ => formats.get(i).copied().unwrap_or(0),
            });
        }
        self.end(at);
    }

    /// `G` or `H`, `CopyInResponse` or `CopyOutResponse`: all columns have the same format.
    pub fn copy_response(&mut self, tag: u8, format: Format, columns: usize) {
        let at = self.begin(tag);
        self.buf.push(format as u8);
        self.i16(columns as i16);
        for _ in 0..columns {
            self.i16(format as i16);
        }
        self.end(at);
    }

    /// `d`, `CopyData`.
    pub fn copy_data(&mut self, data: &[u8]) {
        let at = self.begin(b'd');
        self.buf.extend_from_slice(data);
        self.end(at);
    }

    /// `c`, `CopyDone`.
    pub fn copy_done(&mut self) {
        self.empty(b'c');
    }

    /// `C`, `CommandComplete`: the command and, when it counts rows, the count.
    pub fn command_complete(&mut self, command: &str, rows: Option<u64>) {
        let at = self.begin(b'C');
        self.buf.extend_from_slice(command.as_bytes());
        if let Some(n) = rows {
            self.buf.push(b' ');
            crate::rows::write_u64(&mut self.buf, n);
        }
        self.buf.push(0);
        self.end(at);
    }

    /// `E` or `N`: an error or notice with its fields.
    pub fn error(&mut self, e: &PgError) {
        self.urgent = true;
        let at = self.begin(if e.severity.is_notice() { b'N' } else { b'E' });
        let sev = e.severity.as_str().as_bytes();
        self.field(b'S', sev);
        self.field(b'V', sev);
        self.field(b'C', &e.code);
        self.field(b'M', e.message.as_bytes());
        if let Some(d) = &e.detail {
            self.field(b'D', d.as_bytes());
        }
        if let Some(h) = &e.hint {
            self.field(b'H', h.as_bytes());
        }
        if let Some(w) = &e.context {
            self.field(b'W', w.as_bytes());
        }
        if let Some(o) = &e.object {
            for (code, value) in o.fields() {
                if let Some(v) = value {
                    self.field(code, v.as_bytes());
                }
            }
        }
        if let Some(p) = e.position {
            let mut digits = Vec::with_capacity(10);
            crate::rows::write_u64(&mut digits, u64::from(p));
            self.field(b'P', &digits);
        }
        self.buf.push(0);
        self.end(at);
    }

    /// A protocol 2 error, the only kind a pre-3.0 client reads: `E`, then
    /// `SEVERITY:  message`, a newline and a NUL, with no length.
    pub fn error_v2(&mut self, e: &PgError) {
        self.buf.push(b'E');
        self.buf.extend_from_slice(e.severity.as_str().as_bytes());
        self.buf.extend_from_slice(b":  ");
        self.buf.extend_from_slice(e.message.as_bytes());
        self.buf.extend_from_slice(b"\n\0");
    }

    fn field(&mut self, code: u8, value: &[u8]) {
        self.buf.push(code);
        self.cstr(value);
    }

    /// One byte with no frame: the answer to `SSLRequest` or `GSSENCRequest`.
    pub fn byte(&mut self, b: u8) {
        self.buf.push(b);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{PgError, Severity};

    #[test]
    fn frames_carry_a_length_that_counts_itself() {
        let mut o = Out::default();
        o.parse_complete();
        o.ready(TxStatus::InBlock);
        o.command_complete("SELECT", Some(12));
        o.command_complete("BEGIN", None);
        assert_eq!(
            o.bytes(),
            b"1\0\0\0\x04Z\0\0\0\x05TC\0\0\0\x0eSELECT 12\0C\0\0\0\x0aBEGIN\0"
        );
    }

    #[test]
    fn errors_and_notices_carry_their_fields_in_order() {
        let mut o = Out::default();
        let mut e = PgError::new(Severity::Error, *b"42601", "bad");
        e.detail = Some("d".into());
        e.hint = Some("h".into());
        e.position = Some(17);
        e.context = Some("w".into());
        o.error(&e);
        assert_eq!(
            o.bytes(),
            b"E\0\0\0\x2cSERROR\0VERROR\0C42601\0Mbad\0Dd\0Hh\0Ww\0P17\0\0"
        );
        o.clear();
        o.error(&PgError::new(Severity::Notice, *b"00000", "n"));
        assert_eq!(o.bytes()[0], b'N');
        o.clear();
        o.error_v2(&PgError::fatal(*b"0A000", "old"));
        assert_eq!(o.bytes(), b"EFATAL:  old\n\0");
    }

    #[test]
    fn startup_messages_encode_as_postgres_sends_them() {
        let mut o = Out::default();
        o.auth(0, &[]);
        o.backend_key(7, 9);
        o.negotiate_protocol(0, &["_pq_.x"]);
        o.auth_sasl(&["SCRAM-SHA-256"]);
        o.parameter_description(&[23]);
        o.no_data();
        o.portal_suspended();
        o.empty_query();
        o.bind_complete();
        o.close_complete();
        o.byte(b'N');
        let want: &[u8] = b"R\0\0\0\x08\0\0\0\0K\0\0\0\x0c\0\0\0\x07\0\0\0\x09\
v\0\0\0\x13\0\x03\0\0\0\0\0\x01_pq_.x\0\
R\0\0\0\x17\0\0\0\x0aSCRAM-SHA-256\0\0\
t\0\0\0\x0a\0\x01\0\0\0\x17n\0\0\0\x04s\0\0\0\x04I\0\0\0\x042\0\0\0\x043\0\0\0\x04N";
        assert_eq!(o.bytes(), want);
        assert!(o.capacity() >= o.len());
        o.clear();
        assert!(o.is_empty());
        o.shrink_to(0);
        assert_eq!(o.capacity(), 0);
    }
}
