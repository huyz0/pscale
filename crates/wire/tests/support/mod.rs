//! A client of a listener, over a blocking socket.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use pscale_crypto::{hmac_sha256, pbkdf2_hmac_sha256, sha256};
use pscale_wire::scram::{base64_decode, base64_encode};

/// Logs in as `postgres` with SCRAM and reads up to the first `ReadyForQuery`.
pub fn login(addr: SocketAddr) -> TcpStream {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let mut body = 196_608i32.to_be_bytes().to_vec();
    for kv in ["user", "postgres", "database", "postgres", ""] {
        body.extend_from_slice(kv.as_bytes());
        body.push(0);
    }
    let mut startup = ((body.len() + 4) as i32).to_be_bytes().to_vec();
    startup.extend_from_slice(&body);
    s.write_all(&startup).unwrap();
    expect_auth(&mut s, 10);
    let first_bare = "n=,r=idleclientnonce";
    let first = format!("n,,{first_bare}");
    let mut b = b"SCRAM-SHA-256\0".to_vec();
    b.extend_from_slice(&(first.len() as i32).to_be_bytes());
    b.extend_from_slice(first.as_bytes());
    send(&mut s, b'p', &b);
    let server_first = String::from_utf8(expect_auth(&mut s, 11)).unwrap();
    let attr = |k: &str| {
        server_first
            .split(',')
            .find_map(|p| p.strip_prefix(k))
            .unwrap()
            .to_owned()
    };
    let salted = pbkdf2_hmac_sha256(
        b"secret",
        &base64_decode(attr("s=").as_bytes()).unwrap(),
        attr("i=").parse::<u32>().unwrap().try_into().unwrap(),
    );
    let client_key = hmac_sha256(&salted, b"Client Key");
    let without_proof = format!("c=biws,r={}", attr("r="));
    let auth = format!("{first_bare},{server_first},{without_proof}");
    let sig = hmac_sha256(&sha256(&client_key), auth.as_bytes());
    let proof: Vec<u8> = client_key.iter().zip(sig).map(|(a, b)| a ^ b).collect();
    send(
        &mut s,
        b'p',
        format!("{without_proof},p={}", base64_encode(&proof)).as_bytes(),
    );
    loop {
        let (tag, _) = message(&mut s);
        if tag == b'Z' {
            return s;
        }
    }
}

/// Sends one message.
pub fn send(s: &mut TcpStream, tag: u8, body: &[u8]) {
    let mut m = vec![tag];
    m.extend_from_slice(&((body.len() + 4) as u32).to_be_bytes());
    m.extend_from_slice(body);
    s.write_all(&m).unwrap();
}

/// The next message: its type and body.
pub fn message(s: &mut TcpStream) -> (u8, Vec<u8>) {
    let mut head = [0u8; 5];
    s.read_exact(&mut head).unwrap();
    let len = u32::from_be_bytes(head[1..].try_into().unwrap()) as usize;
    let mut body = vec![0; len - 4];
    s.read_exact(&mut body).unwrap();
    (head[0], body)
}

fn expect_auth(s: &mut TcpStream, code: i32) -> Vec<u8> {
    loop {
        let (tag, body) = message(s);
        if tag == b'R' {
            assert_eq!(body[..4], code.to_be_bytes());
            return body[4..].to_vec();
        }
        assert_ne!(tag, b'E', "{}", String::from_utf8_lossy(&body));
    }
}
