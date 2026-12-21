//! SCRAM-SHA-256 (RFC 5802, RFC 7677), the server side, as Postgres 17's
//! `auth-scram.c` runs it: the same messages, the same refusals, and a mock
//! exchange for an unknown role that fails exactly as a wrong password does.
//! Every primitive goes through `pscale-crypto` (OQ-42).

use std::borrow::Cow;
use std::num::NonZeroU32;

use pscale_crypto::{SHA256_LEN, SecureRandom, ct_eq, hmac_sha256, pbkdf2_hmac_sha256, sha256};

use crate::error::{PgError, code};

/// The mechanism offered without TLS.
pub const MECHANISM: &str = "SCRAM-SHA-256";
/// Postgres's default `scram_iterations`.
pub const ITERATIONS: u32 = 4096;
/// Raw server nonce bytes, Postgres's `SCRAM_RAW_NONCE_LEN`.
const NONCE_LEN: usize = 18;

/// What the server stores for a role: never the password. `Debug` shows
/// no key byte: a leaked `ServerKey` lets anyone pose as the server.
#[derive(Clone, PartialEq, Eq)]
pub struct Verifier {
    /// PBKDF2 iterations.
    pub iterations: u32,
    /// The salt.
    pub salt: Vec<u8>,
    /// `H(ClientKey)`.
    pub stored_key: [u8; SHA256_LEN],
    /// `HMAC(SaltedPassword, "Server Key")`.
    pub server_key: [u8; SHA256_LEN],
}

impl std::fmt::Debug for Verifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Verifier")
            .field("iterations", &self.iterations)
            .finish_non_exhaustive()
    }
}

impl Verifier {
    /// The verifier of `password`, as `CREATE ROLE ... PASSWORD` would store it.
    pub fn from_password(password: &str, salt: &[u8], iterations: u32) -> Self {
        let n = NonZeroU32::new(iterations.max(1)).unwrap_or(NonZeroU32::MIN);
        // `scram_build_secret`: the SASLprep'd password, or the password as
        // it is when SASLprep refuses it.
        let prepared = saslprep(password.as_bytes());
        let bytes = prepared.as_deref().unwrap_or(password.as_bytes());
        let salted = pbkdf2_hmac_sha256(bytes, salt, n);
        let client_key = hmac_sha256(&salted, b"Client Key");
        Self {
            iterations,
            salt: salt.to_vec(),
            stored_key: sha256(&client_key),
            server_key: hmac_sha256(&salted, b"Server Key"),
        }
    }

    /// Postgres's stored form, `SCRAM-SHA-256$<iter>:<salt>$<StoredKey>:<ServerKey>`.
    pub fn parse(s: &str) -> Option<Self> {
        let rest = s.strip_prefix("SCRAM-SHA-256$")?;
        let (iter_salt, keys) = rest.split_once('$')?;
        let (iter, salt) = iter_salt.split_once(':')?;
        let (stored, server) = keys.split_once(':')?;
        Some(Self {
            iterations: iter.parse().ok()?,
            salt: base64_decode(salt.as_bytes())?,
            stored_key: base64_decode(stored.as_bytes())?.try_into().ok()?,
            server_key: base64_decode(server.as_bytes())?.try_into().ok()?,
        })
    }
}

fn malformed(detail: impl Into<Cow<'static, str>>) -> PgError {
    PgError::fatal(code::PROTOCOL_VIOLATION, "malformed SCRAM message").with_detail(detail)
}

/// The authentication failure Postgres reports for a wrong password and an unknown role alike.
pub fn auth_failed(user: &str) -> PgError {
    PgError::fatal(
        code::INVALID_PASSWORD,
        format!("password authentication failed for user \"{user}\""),
    )
}

/// A byte as Postgres's `sanitize_char` shows it in an error.
fn sanitize_char(c: u8) -> String {
    if (0x21..=0x7e).contains(&c) {
        format!("'{}'", c as char)
    } else {
        format!("0x{c:02x}")
    }
}

/// Reads a client message as Postgres's `auth-scram.c` reads its NUL-terminated
/// copy: one attribute at a time, the end of input reading as a NUL.
struct Scan<'a> {
    s: &'a [u8],
    at: usize,
}

impl<'a> Scan<'a> {
    fn peek(&self) -> u8 {
        self.s.get(self.at).copied().unwrap_or(0)
    }

    fn rest(&self) -> &'a [u8] {
        self.s.get(self.at..).unwrap_or_default()
    }

    /// The value after `=`, up to a comma (consumed) or the end.
    fn value_after(&mut self, attr: u8) -> Result<&'a [u8], PgError> {
        self.at += 1;
        if self.peek() != b'=' {
            return Err(malformed(format!(
                "Expected character \"=\" for attribute \"{}\".",
                attr as char
            )));
        }
        self.at += 1;
        let rest = self.rest();
        let end = rest.iter().position(|&c| c == b',').unwrap_or(rest.len());
        // Past the comma; at the end this steps over the implicit NUL, which
        // `peek` and `rest` read as the end again.
        self.at += end + 1;
        Ok(&rest[..end])
    }

    /// `read_attr_value`: attribute `attr`, then its value.
    fn value(&mut self, attr: u8) -> Result<&'a [u8], PgError> {
        if self.peek() != attr {
            return Err(malformed(format!(
                "Expected attribute \"{}\" but found \"{}\".",
                attr as char,
                sanitize_char(self.peek())
            )));
        }
        self.value_after(attr)
    }

    /// `read_any_attr`: any letter attribute and its value.
    fn any(&mut self) -> Result<(u8, &'a [u8]), PgError> {
        let attr = self.peek();
        if attr == 0 {
            return Err(malformed("Attribute expected, but found end of string."));
        }
        if !attr.is_ascii_alphabetic() {
            return Err(malformed(format!(
                "Attribute expected, but found invalid character \"{}\".",
                sanitize_char(attr)
            )));
        }
        Ok((attr, self.value_after(attr)?))
    }
}

/// One SCRAM exchange in progress. `Debug` shows no key byte.
pub struct Exchange {
    verifier: Verifier,
    real: bool,
    server_nonce: String,
    cbind_flag: u8,
    client_nonce: String,
    client_first_bare: Vec<u8>,
    server_first: String,
}

impl std::fmt::Debug for Exchange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Exchange")
            .field("verifier", &self.verifier)
            .field("real", &self.real)
            .finish_non_exhaustive()
    }
}

/// Checks a client message as Postgres's `scram_exchange` does before parsing it.
fn input(data: &[u8]) -> Result<&[u8], PgError> {
    if data.is_empty() {
        return Err(malformed("The message is empty."));
    }
    if data.contains(&0) {
        return Err(malformed("Message length does not match input length."));
    }
    Ok(data)
}

impl Exchange {
    /// Starts an exchange for `verifier`, or a mock one with a salt derived from
    /// `user` under `mock_secret` when the role does not exist.
    pub fn new(
        verifier: Option<Verifier>,
        user: &str,
        mock_secret: &[u8; 32],
        rng: &mut dyn SecureRandom,
    ) -> Result<Self, PgError> {
        let real = verifier.is_some();
        let verifier = verifier.unwrap_or_else(|| {
            let mac = hmac_sha256(mock_secret, user.as_bytes());
            Verifier {
                iterations: ITERATIONS,
                salt: mac[..16].to_vec(),
                stored_key: [0; SHA256_LEN],
                server_key: [0; SHA256_LEN],
            }
        });
        let mut raw = [0u8; NONCE_LEN];
        rng.fill(&mut raw)
            .map_err(|_| PgError::fatal(*b"XX000", "could not generate random nonce"))?;
        Ok(Self {
            verifier,
            real,
            server_nonce: base64_encode(&raw),
            cbind_flag: 0,
            client_nonce: String::new(),
            client_first_bare: Vec::new(),
            server_first: String::new(),
        })
    }

    /// Reads `client-first-message` for `mechanism`; returns
    /// `server-first-message`. Follows `read_client_first_message`.
    pub fn client_first(&mut self, mechanism: &str, data: &[u8]) -> Result<Vec<u8>, PgError> {
        if mechanism != MECHANISM {
            return Err(PgError::fatal(
                code::PROTOCOL_VIOLATION,
                "client selected an invalid SASL authentication mechanism",
            ));
        }
        let mut p = Scan {
            s: input(data)?,
            at: 0,
        };
        self.cbind_flag = p.peek();
        match p.peek() {
            b'n' | b'y' => {
                p.at += 1;
                if p.peek() != b',' {
                    return Err(malformed(format!(
                        "Comma expected, but found character \"{}\".",
                        sanitize_char(p.peek())
                    )));
                }
                p.at += 1;
            }
            b'p' => {
                return Err(malformed(
                    "The client selected SCRAM-SHA-256 without channel binding, but the SCRAM message includes channel binding data.",
                ));
            }
            c => {
                return Err(malformed(format!(
                    "Unexpected channel-binding flag \"{}\".",
                    sanitize_char(c)
                )));
            }
        }
        if p.peek() == b'a' {
            return Err(PgError::fatal(
                code::FEATURE_NOT_SUPPORTED,
                "client uses authorization identity, but it is not supported",
            ));
        }
        if p.peek() != b',' {
            return Err(malformed(format!(
                "Unexpected attribute \"{}\" in client-first-message.",
                sanitize_char(p.peek())
            )));
        }
        p.at += 1;
        let bare = p.rest();
        if p.peek() == b'm' {
            return Err(PgError::fatal(
                code::FEATURE_NOT_SUPPORTED,
                "client requires an unsupported SCRAM extension",
            ));
        }
        // The user name is read and ignored: the startup packet's is used.
        p.value(b'n')?;
        let nonce = p.value(b'r')?;
        if !nonce
            .iter()
            .all(|c| (0x21..=0x7e).contains(c) && *c != b',')
        {
            return Err(PgError::fatal(
                code::PROTOCOL_VIOLATION,
                "non-printable characters in SCRAM nonce",
            ));
        }
        while p.peek() != 0 {
            p.any()?;
        }
        // Printable ASCII, checked above.
        self.client_nonce = nonce.iter().map(|&c| c as char).collect();
        self.client_first_bare = bare.to_vec();
        self.server_first = format!(
            "r={}{},s={},i={}",
            self.client_nonce,
            self.server_nonce,
            base64_encode(&self.verifier.salt),
            self.verifier.iterations
        );
        Ok(self.server_first.clone().into_bytes())
    }

    /// Reads `client-final-message`; returns `server-final-message`, or the
    /// error to send. `user` names the role in the failure message. Follows
    /// `read_client_final_message`, then `verify_final_nonce` and
    /// `verify_client_proof`.
    pub fn client_final(&mut self, data: &[u8], user: &str) -> Result<Vec<u8>, PgError> {
        let msg = input(data)?;
        let mut p = Scan { s: msg, at: 0 };
        // Without TLS the only binding inputs are the bare GS2 headers "n,," and "y,,".
        let cbind = p.value(b'c')?;
        if !(cbind == b"biws" && self.cbind_flag == b'n'
            || cbind == b"eSws" && self.cbind_flag == b'y')
        {
            return Err(PgError::fatal(
                code::PROTOCOL_VIOLATION,
                "unexpected SCRAM channel-binding attribute in client-final-message",
            ));
        }
        let nonce = p.value(b'r')?;
        let (proof_at, proof) = loop {
            let at = p.at;
            let (attr, value) = p.any()?;
            if attr == b'p' {
                break (at, value);
            }
        };
        let proof = base64_decode(proof)
            .filter(|v| v.len() == SHA256_LEN)
            .ok_or_else(|| malformed("Malformed proof in client-final-message."))?;
        if p.peek() != 0 {
            return Err(malformed(
                "Garbage found at the end of client-final-message.",
            ));
        }
        let want = [self.client_nonce.as_bytes(), self.server_nonce.as_bytes()].concat();
        if nonce != want {
            return Err(
                PgError::fatal(code::PROTOCOL_VIOLATION, "invalid SCRAM response")
                    .with_detail("Nonce does not match."),
            );
        }
        // The message without ",p=...": everything before the comma ahead of the proof.
        let without_proof = &msg[..proof_at - 1];
        let mut auth_message = Vec::with_capacity(
            self.client_first_bare.len() + self.server_first.len() + without_proof.len() + 2,
        );
        auth_message.extend_from_slice(&self.client_first_bare);
        auth_message.push(b',');
        auth_message.extend_from_slice(self.server_first.as_bytes());
        auth_message.push(b',');
        auth_message.extend_from_slice(without_proof);
        let signature = hmac_sha256(&self.verifier.stored_key, &auth_message);
        let mut client_key = [0u8; SHA256_LEN];
        for (k, (p, s)) in client_key.iter_mut().zip(proof.iter().zip(signature)) {
            *k = p ^ s;
        }
        if ct_eq(&sha256(&client_key), &self.verifier.stored_key).is_err() || !self.real {
            return Err(auth_failed(user));
        }
        let server_signature = hmac_sha256(&self.verifier.server_key, &auth_message);
        Ok(format!("v={}", base64_encode(&server_signature)).into_bytes())
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding.
pub fn base64_encode(data: &[u8]) -> String {
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                s.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

/// Standard base64 with padding; `None` on any other input.
pub fn base64_decode(s: &[u8]) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    for (ci, chunk) in s.chunks(4).enumerate() {
        let last = ci == s.len() / 4 - 1;
        let pad = chunk.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 || (pad > 0 && !last) {
            return None;
        }
        let mut n = 0u32;
        for &c in &chunk[..4 - pad] {
            let v = B64.iter().position(|&b| b == c)? as u32;
            n = (n << 6) | v;
        }
        n <<= 6 * pad as u32;
        let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        out.extend_from_slice(&bytes[..3 - pad]);
    }
    Some(out)
}

mod saslprep;

pub use saslprep::{Refused, saslprep};

#[cfg(test)]
mod tests;
