//! RFC 7677's SCRAM-SHA-256 example, written from the RFC's text, and the
//! refusals Postgres 17's `auth-scram.c` makes.

use pscale_crypto::{CryptoError, SecureRandom};

use super::*;

struct Fixed(u8);

impl SecureRandom for Fixed {
    fn fill(&mut self, buf: &mut [u8]) -> Result<(), CryptoError> {
        buf.fill(self.0);
        Ok(())
    }
}

struct Broken;

impl SecureRandom for Broken {
    fn fill(&mut self, _: &mut [u8]) -> Result<(), CryptoError> {
        Err(CryptoError)
    }
}

const SALT: &str = "W22ZaJ0SNY7soEsUEjb6gQ==";
const CLIENT_FIRST: &str = "n,,n=user,r=rOprNGfwEbeRWgbNEkqO";
const SERVER_FIRST: &str =
    "r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096";
const CLIENT_FINAL: &str = "c=biws,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,p=dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ=";
const SERVER_FINAL: &str = "v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=";

fn rfc_exchange() -> Exchange {
    let salt = base64_decode(SALT.as_bytes()).unwrap();
    let v = Verifier::from_password("pencil", &salt, 4096);
    let mut x = Exchange::new(Some(v), "user", &[0; 32], &mut Fixed(1)).unwrap();
    x.server_nonce = "%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0".into();
    x
}

#[test]
fn rfc_7677_example_passes() {
    let mut x = rfc_exchange();
    let first = x.client_first(MECHANISM, CLIENT_FIRST.as_bytes()).unwrap();
    assert_eq!(String::from_utf8(first).unwrap(), SERVER_FIRST);
    let fin = x.client_final(CLIENT_FINAL.as_bytes(), "user").unwrap();
    assert_eq!(String::from_utf8(fin).unwrap(), SERVER_FINAL);
}

#[test]
fn a_wrong_proof_and_an_unknown_role_fail_alike() {
    let mut x = rfc_exchange();
    x.client_first(MECHANISM, CLIENT_FIRST.as_bytes()).unwrap();
    let bad = CLIENT_FINAL.replace("p=dHz", "p=eHz");
    let e = x.client_final(bad.as_bytes(), "user").unwrap_err();
    assert_eq!(e, auth_failed("user"));
    assert_eq!(
        e.message,
        "password authentication failed for user \"user\""
    );
    assert_eq!(e.sqlstate(), "28P01");

    let secret = [7u8; 32];
    let mut m = Exchange::new(None, "ghost", &secret, &mut Fixed(1)).unwrap();
    let first =
        String::from_utf8(m.client_first(MECHANISM, CLIENT_FIRST.as_bytes()).unwrap()).unwrap();
    // The mock salt is stable per role and looks like a real one.
    let mut again = Exchange::new(None, "ghost", &secret, &mut Fixed(2)).unwrap();
    let first2 = String::from_utf8(
        again
            .client_first(MECHANISM, CLIENT_FIRST.as_bytes())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(first.split(',').nth(1), first2.split(',').nth(1));
    assert!(first.ends_with(",i=4096"));
    let nonce = first.split(',').next().unwrap();
    let fin = format!("c=biws,{nonce},p={}", base64_encode(&[0; 32]));
    assert_eq!(
        m.client_final(fin.as_bytes(), "ghost").unwrap_err(),
        auth_failed("ghost")
    );
}

#[test]
fn refuses_what_postgres_refuses() {
    let first_err = |mech: &str, msg: &str| {
        let mut x = rfc_exchange();
        let e = x.client_first(mech, msg.as_bytes()).unwrap_err();
        (
            e.sqlstate().to_owned(),
            e.message.into_owned(),
            e.detail.map(|d| d.into_owned()),
        )
    };
    assert_eq!(
        first_err("SCRAM-SHA-256-PLUS", CLIENT_FIRST).1,
        "client selected an invalid SASL authentication mechanism"
    );
    let p = first_err(MECHANISM, "p=tls-server-end-point,,n=,r=abc");
    assert_eq!(
        (p.0.as_str(), p.1.as_str()),
        ("08P01", "malformed SCRAM message")
    );
    assert!(p.2.unwrap().contains("without channel binding"));
    assert_eq!(
        first_err(MECHANISM, "x,,n=,r=abc").1,
        "malformed SCRAM message"
    );
    assert_eq!(
        first_err(MECHANISM, "").2.as_deref(),
        Some("The message is empty.")
    );
    assert_eq!(
        first_err(MECHANISM, "n,,n=\0,r=abc").2.as_deref(),
        Some("Message length does not match input length.")
    );
    // Details as `read_client_first_message` words them (auth-scram.c, Postgres 17).
    let detail = |msg: &str| first_err(MECHANISM, msg).2.unwrap_or_default();
    assert_eq!(detail("n"), "Comma expected, but found character \"0x00\".");
    assert_eq!(
        detail("x,,n=,r=a"),
        "Unexpected channel-binding flag \"'x'\"."
    );
    assert_eq!(first_err(MECHANISM, "n,a=x,n=,r=abc").0, "0A000");
    assert_eq!(
        detail("n,x"),
        "Unexpected attribute \"'x'\" in client-first-message."
    );
    assert_eq!(first_err(MECHANISM, "n,,m=x,n=,r=abc").0, "0A000");
    assert_eq!(
        detail("n,,r=abc"),
        "Expected attribute \"n\" but found \"'r'\"."
    );
    assert_eq!(
        detail("n,,n"),
        "Expected character \"=\" for attribute \"n\"."
    );
    assert_eq!(
        detail("n,,n="),
        "Expected attribute \"r\" but found \"0x00\"."
    );
    // A trailing comma ends the nonce and leaves nothing to read: accepted, as in Postgres.
    assert!(
        rfc_exchange()
            .client_first(MECHANISM, b"n,,n=,r=a,")
            .is_ok()
    );
    assert_eq!(
        detail("n,,n=,r=a,1=x"),
        "Attribute expected, but found invalid character \"'1'\"."
    );
    assert_eq!(
        first_err(MECHANISM, "n,,n=,r=a\u{7f}").1,
        "non-printable characters in SCRAM nonce"
    );
    // An empty nonce and extensions after it are accepted, as Postgres accepts them.
    let mut x = rfc_exchange();
    assert!(x.client_first(MECHANISM, b"y,,n=,r=,e=f").is_ok());
    assert_eq!(
        Exchange::new(None, "u", &[0; 32], &mut Broken)
            .unwrap_err()
            .sqlstate(),
        "XX000"
    );

    // Details as `read_client_final_message` words them.
    let final_err = |msg: &str| {
        let mut x = rfc_exchange();
        x.client_first(MECHANISM, CLIENT_FIRST.as_bytes()).unwrap();
        let e = x.client_final(msg.as_bytes(), "user").unwrap_err();
        (
            e.sqlstate().to_owned(),
            e.detail
                .map(|d| d.into_owned())
                .unwrap_or(e.message.into_owned()),
        )
    };
    let nonce = "r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0";
    let proof = format!("p={}", base64_encode(&[0; 32]));
    assert_eq!(
        final_err("c=biws").1,
        "Expected attribute \"r\" but found \"0x00\"."
    );
    assert_eq!(
        final_err(&format!("c=biws,{nonce}")).1,
        "Attribute expected, but found end of string."
    );
    assert_eq!(
        final_err(&format!("x=biws,{nonce},p=AAAA")).1,
        "Expected attribute \"c\" but found \"'x'\"."
    );
    // The channel-binding input must match the client's flag: "n" sent "biws".
    assert_eq!(
        final_err(&format!("c=eSws,{nonce},{proof}")).1,
        "unexpected SCRAM channel-binding attribute in client-final-message"
    );
    assert_eq!(
        final_err(&format!("c=biws,{nonce},p=!!!!")).1,
        "Malformed proof in client-final-message."
    );
    assert_eq!(
        final_err(&format!("c=biws,{nonce},p=AAAA")).1,
        "Malformed proof in client-final-message."
    );
    assert_eq!(
        final_err(&format!("c=biws,{nonce},{proof},x=y")).1,
        "Garbage found at the end of client-final-message."
    );
    // The proof's form is checked before the nonce, as in Postgres.
    assert_eq!(
        final_err("c=biws,r=wrong,p=AAAA").1,
        "Malformed proof in client-final-message."
    );
    let mut x = rfc_exchange();
    x.client_first(MECHANISM, CLIENT_FIRST.as_bytes()).unwrap();
    let e = x
        .client_final(format!("c=biws,r=wrong,{proof}").as_bytes(), "user")
        .unwrap_err();
    assert_eq!(e.message, "invalid SCRAM response");
    assert_eq!(e.detail.as_deref(), Some("Nonce does not match."));
    assert_eq!(final_err("").1, "The message is empty.");
    // Attributes between the nonce and the proof are skipped.
    assert_eq!(final_err(&format!("c=biws,{nonce},e=f,{proof}")).0, "28P01");

    // A "y" client must send "eSws" and nothing else.
    let y_final = |cbind: &str| {
        let mut x = rfc_exchange();
        x.client_first(MECHANISM, CLIENT_FIRST.replacen('n', "y", 1).as_bytes())
            .unwrap();
        let e = x
            .client_final(format!("c={cbind},{nonce},{proof}").as_bytes(), "user")
            .unwrap_err();
        e.sqlstate().to_owned()
    };
    assert_eq!(y_final("eSws"), "28P01");
    assert_eq!(y_final("biws"), "08P01");
}

#[test]
fn verifiers_parse_postgres_stored_form() {
    let salt = base64_decode(SALT.as_bytes()).unwrap();
    let v = Verifier::from_password("pencil", &salt, 4096);
    let stored = format!(
        "SCRAM-SHA-256$4096:{SALT}${}:{}",
        base64_encode(&v.stored_key),
        base64_encode(&v.server_key)
    );
    assert_eq!(Verifier::parse(&stored), Some(v));
    assert_eq!(Verifier::parse("md5abc"), None);
    assert_eq!(Verifier::parse("SCRAM-SHA-256$x:AA==$AA==:AA=="), None);
}

#[test]
fn base64_round_trips_and_refuses_bad_input() {
    for n in 0..20usize {
        let data: Vec<u8> = (0..n as u8).map(|i| i.wrapping_mul(37)).collect();
        assert_eq!(base64_decode(base64_encode(&data).as_bytes()), Some(data));
    }
    assert_eq!(base64_encode(b"n,,"), "biws");
    assert_eq!(base64_decode(b"abc"), None);
    assert_eq!(base64_decode(b"a==="), None);
    assert_eq!(base64_decode(b"ab==abcd"), None);
    assert_eq!(base64_decode(b"ab!d"), None);
}

#[test]
fn debug_shows_no_key_bytes() {
    let x = rfc_exchange();
    let v = Verifier::from_password("pencil", &[1; 16], 1);
    for shown in [format!("{x:?}"), format!("{v:?}")] {
        assert!(shown.contains("iterations"), "{shown}");
        assert!(!shown.contains("key"), "{shown}");
        assert!(!shown.contains("salt"), "{shown}");
    }
}
