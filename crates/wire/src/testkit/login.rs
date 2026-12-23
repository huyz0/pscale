//! The client side of startup and SCRAM-SHA-256, sans-I/O, to bring a
//! [`Connection`] to `ReadyForQuery` in tests and benches.

use pscale_crypto::{SecureRandom, hmac_sha256, pbkdf2_hmac_sha256, sha256};

use crate::conn::{Config, Connection, Flow};
use crate::engine::{CancelFlag, Service};
use crate::scram::{base64_decode, base64_encode};

use super::constant::now;

/// A startup message for `user` and `database` at protocol 3.0.
pub fn startup_message(user: &str, database: &str) -> Vec<u8> {
    let mut body = 196_608u32.to_be_bytes().to_vec();
    for s in ["user", user, "database", database, ""] {
        body.extend_from_slice(s.as_bytes());
        body.push(0);
    }
    let mut m = ((body.len() + 4) as u32).to_be_bytes().to_vec();
    m.extend_from_slice(&body);
    m
}

/// A frontend message: tag, length, body.
pub fn message(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut m = vec![tag];
    m.extend_from_slice(&((body.len() + 4) as u32).to_be_bytes());
    m.extend_from_slice(body);
    m
}

/// Splits backend output into (tag, body) messages.
pub fn messages(mut buf: &[u8]) -> Vec<(u8, &[u8])> {
    let mut v = Vec::new();
    while buf.len() >= 5 {
        let len = u32::from_be_bytes([buf[1], buf[2], buf[3], buf[4]]) as usize;
        v.push((buf[0], &buf[5..1 + len]));
        buf = &buf[1 + len..];
    }
    v
}

fn step<S: Service>(
    conn: &mut Connection<S>,
    svc: &S,
    rng: &mut (dyn SecureRandom + Send),
    input: &[u8],
) -> Vec<u8> {
    conn.feed(input);
    let mut out = Vec::new();
    let flow = now(conn.process(svc, rng, &mut out)).expect("a Vec never fails");
    assert_eq!(
        flow,
        Flow::Continue,
        "the login closed: {:?}",
        messages(&out)
    );
    out
}

/// A connection logged in as `user` with `password`, at its first `ReadyForQuery`.
pub fn logged_in<S: Service>(
    svc: &S,
    rng: &mut (dyn SecureRandom + Send),
    user: &str,
    password: &str,
) -> Connection<S> {
    logged_in_as(svc, rng, (user, password), 1, CancelFlag::new())
}

/// [`logged_in`] with this backend pid and cancel flag, for tests that run
/// several sessions of one service or cancel one.
pub fn logged_in_as<S: Service>(
    svc: &S,
    rng: &mut (dyn SecureRandom + Send),
    (user, password): (&str, &str),
    pid: u32,
    cancel: CancelFlag,
) -> Connection<S> {
    let config = Config {
        max_message_bytes: crate::conn::DEFAULT_MAX_MESSAGE,
        pid,
        key: 2,
    };
    let mut conn = Connection::new(config, cancel);
    now(log_in(user, password, async |input| {
        step(&mut conn, svc, rng, &input)
    }));
    conn
}

/// Says who the client is through `ask`, which sends its argument and answers what comes back.
/// Returns the last answer: everything after `AuthenticationSASLContinue`.
pub async fn log_in(
    user: &str,
    password: &str,
    ask: impl AsyncFnMut(Vec<u8>) -> Vec<u8>,
) -> Vec<u8> {
    let out = log_in_to("postgres", user, password, ask).await;
    let last = messages(&out).last().map(|m| m.0);
    assert_eq!(last, Some(b'Z'), "{:?}", messages(&out));
    out
}

/// [`log_in`] to `database`, which may refuse.
pub async fn log_in_to(
    database: &str,
    user: &str,
    password: &str,
    mut ask: impl AsyncFnMut(Vec<u8>) -> Vec<u8>,
) -> Vec<u8> {
    let out = ask(startup_message(user, database)).await;
    assert_eq!(messages(&out)[0].0, b'R');
    let first_bare = "n=,r=testkitclientnonce";
    let first = format!("n,,{first_bare}");
    let mut b = b"SCRAM-SHA-256\0".to_vec();
    b.extend_from_slice(&(first.len() as i32).to_be_bytes());
    b.extend_from_slice(first.as_bytes());
    let out = ask(message(b'p', &b)).await;
    let server_first = std::str::from_utf8(&messages(&out)[0].1[4..])
        .expect("utf-8")
        .to_owned();
    let attr = |k: &str| {
        server_first
            .split(',')
            .find_map(|p| p.strip_prefix(k))
            .expect("attribute")
            .to_owned()
    };
    let iterations: u32 = attr("i=").parse().expect("iterations");
    let salt = base64_decode(attr("s=").as_bytes()).expect("salt");
    let salted = pbkdf2_hmac_sha256(
        password.as_bytes(),
        &salt,
        iterations.try_into().expect("nonzero"),
    );
    let client_key = hmac_sha256(&salted, b"Client Key");
    let without_proof = format!("c=biws,r={}", attr("r="));
    let auth = format!("{first_bare},{server_first},{without_proof}");
    let sig = hmac_sha256(&sha256(&client_key), auth.as_bytes());
    let proof: Vec<u8> = client_key.iter().zip(sig).map(|(a, b)| a ^ b).collect();
    let last = format!("{without_proof},p={}", base64_encode(&proof));
    ask(message(b'p', last.as_bytes())).await
}
