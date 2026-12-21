//! SCRAM-SHA-256 (RFC 5802, RFC 7677), the server side, as Postgres 17's
//! `auth-scram.c` runs it: the same messages, the same refusals, and a mock
//! exchange for an unknown role that fails exactly as a wrong password does.
//! Every primitive goes through `pscale-crypto` (OQ-42).

use std::num::NonZeroU32;

use pscale_crypto::{SHA256_LEN, SecureRandom, ct_eq, hmac_sha256, pbkdf2_hmac_sha256, sha256};

use crate::error::{PgError, code};

/// The mechanism offered without TLS.
pub const MECHANISM: &str = "SCRAM-SHA-256";
/// Postgres's default `scram_iterations`.
pub const ITERATIONS: u32 = 4096;
/// Raw server nonce bytes, Postgres's `SCRAM_RAW_NONCE_LEN`.
const NONCE_LEN: usize = 18;

/// What the server stores for a role: never the password.
#[derive(Clone, PartialEq, Eq, Debug)]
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

impl Verifier {
    /// The verifier of `password`, as `CREATE ROLE ... PASSWORD` would store it.
    pub fn from_password(password: &str, salt: &[u8], iterations: u32) -> Self {
        let n = NonZeroU32::new(iterations.max(1)).unwrap_or(NonZeroU32::MIN);
        let salted = pbkdf2_hmac_sha256(password.as_bytes(), salt, n);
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

fn malformed(detail: &'static str) -> PgError {
    PgError::fatal(code::PROTOCOL_VIOLATION, "malformed SCRAM message").with_detail(detail)
}

/// The authentication failure Postgres reports for a wrong password and an unknown role alike.
pub fn auth_failed(user: &str) -> PgError {
    PgError::fatal(
        code::INVALID_PASSWORD,
        format!("password authentication failed for user \"{user}\""),
    )
}

/// One SCRAM exchange in progress.
#[derive(Debug)]
pub struct Exchange {
    verifier: Verifier,
    real: bool,
    server_nonce: String,
    client_first_bare: String,
    server_first: String,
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
            client_first_bare: String::new(),
            server_first: String::new(),
        })
    }

    /// Reads `client-first-message` for `mechanism`; returns `server-first-message`.
    pub fn client_first(&mut self, mechanism: &str, data: &[u8]) -> Result<Vec<u8>, PgError> {
        if mechanism != MECHANISM {
            return Err(PgError::fatal(
                code::PROTOCOL_VIOLATION,
                "client selected an invalid SASL authentication mechanism",
            ));
        }
        let msg =
            std::str::from_utf8(data).map_err(|_| malformed("Message is not valid UTF-8."))?;
        let (flag, rest) = msg
            .split_at_checked(1)
            .ok_or_else(|| malformed("Unexpected end of input."))?;
        match flag {
            "n" | "y" => {}
            "p" => {
                return Err(malformed(
                    "The client selected SCRAM-SHA-256 without channel binding, but the SCRAM message includes channel binding data.",
                ));
            }
            _ => return Err(malformed("Unexpected channel-binding flag.")),
        }
        let rest = rest
            .strip_prefix(',')
            .ok_or_else(|| malformed("Comma expected."))?;
        if rest.starts_with("a=") {
            return Err(PgError::fatal(
                code::FEATURE_NOT_SUPPORTED,
                "client uses authorization identity, but it is not supported",
            ));
        }
        let bare = rest
            .strip_prefix(',')
            .ok_or_else(|| malformed("Comma expected."))?;
        if bare.starts_with("m=") {
            return Err(PgError::fatal(
                code::FEATURE_NOT_SUPPORTED,
                "client requires an unsupported SCRAM extension",
            ));
        }
        let mut parts = bare.split(',');
        if !parts.next().is_some_and(|p| p.starts_with("n=")) {
            return Err(malformed("Expected attribute \"n\"."));
        }
        let nonce = parts
            .next()
            .and_then(|p| p.strip_prefix("r="))
            .ok_or_else(|| malformed("Expected attribute \"r\"."))?;
        if nonce.is_empty() || !nonce.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
            return Err(malformed("Client nonce contains invalid characters."));
        }
        self.client_first_bare = bare.to_owned();
        self.server_first = format!(
            "r={nonce}{},s={},i={}",
            self.server_nonce,
            base64_encode(&self.verifier.salt),
            self.verifier.iterations
        );
        Ok(self.server_first.clone().into_bytes())
    }

    /// Reads `client-final-message`; returns `server-final-message`, or the
    /// error to send. `user` names the role in the failure message.
    pub fn client_final(&mut self, data: &[u8], user: &str) -> Result<Vec<u8>, PgError> {
        let msg =
            std::str::from_utf8(data).map_err(|_| malformed("Message is not valid UTF-8."))?;
        let (without_proof, proof) = msg
            .rsplit_once(",p=")
            .ok_or_else(|| malformed("Expected attribute \"p\"."))?;
        let mut parts = without_proof.split(',');
        let cbind = parts
            .next()
            .and_then(|p| p.strip_prefix("c="))
            .ok_or_else(|| malformed("Expected attribute \"c\"."))?;
        // Without TLS the only binding inputs are the bare GS2 headers "n,," and "y,,".
        if cbind != "biws" && cbind != "eSws" {
            return Err(PgError::fatal(
                code::INVALID_AUTHORIZATION,
                "SCRAM channel binding check failed",
            ));
        }
        let nonce = parts
            .next()
            .and_then(|p| p.strip_prefix("r="))
            .ok_or_else(|| malformed("Expected attribute \"r\"."))?;
        let want_nonce = self
            .server_first
            .split(',')
            .next()
            .unwrap_or("")
            .strip_prefix("r=")
            .unwrap_or("");
        if nonce != want_nonce {
            return Err(malformed("Nonce does not match."));
        }
        let proof = base64_decode(proof.as_bytes())
            .ok_or_else(|| malformed("Malformed proof in client-final-message."))?;
        if proof.len() != SHA256_LEN {
            return Err(malformed("Malformed proof in client-final-message."));
        }
        let auth_message = format!(
            "{},{},{}",
            self.client_first_bare, self.server_first, without_proof
        );
        let signature = hmac_sha256(&self.verifier.stored_key, auth_message.as_bytes());
        let mut client_key = [0u8; SHA256_LEN];
        for (k, (p, s)) in client_key.iter_mut().zip(proof.iter().zip(signature)) {
            *k = p ^ s;
        }
        if ct_eq(&sha256(&client_key), &self.verifier.stored_key).is_err() || !self.real {
            return Err(auth_failed(user));
        }
        let server_signature = hmac_sha256(&self.verifier.server_key, auth_message.as_bytes());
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

#[cfg(test)]
mod tests;
