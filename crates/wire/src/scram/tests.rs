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
    assert_eq!(first_err(MECHANISM, "").1, "malformed SCRAM message");
    assert_eq!(first_err(MECHANISM, "n").1, "malformed SCRAM message");
    assert_eq!(first_err(MECHANISM, "n,a=x,n=,r=abc").0, "0A000");
    assert_eq!(first_err(MECHANISM, "n,x").1, "malformed SCRAM message");
    assert_eq!(first_err(MECHANISM, "n,,m=x,n=,r=abc").0, "0A000");
    assert_eq!(
        first_err(MECHANISM, "n,,r=abc").2.unwrap(),
        "Expected attribute \"n\"."
    );
    assert_eq!(
        first_err(MECHANISM, "n,,n=").2.unwrap(),
        "Expected attribute \"r\"."
    );
    assert!(
        first_err(MECHANISM, "n,,n=,r=")
            .2
            .unwrap()
            .contains("invalid characters")
    );
    assert_eq!(
        first_err(MECHANISM, "\u{0}\u{ff}").1,
        "malformed SCRAM message"
    );
    assert_eq!(
        Exchange::new(None, "u", &[0; 32], &mut Broken)
            .unwrap_err()
            .sqlstate(),
        "XX000"
    );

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
    assert_eq!(final_err("c=biws").1, "Expected attribute \"p\".");
    assert_eq!(
        final_err(&format!("x=biws,{nonce},p=AAAA")).1,
        "Expected attribute \"c\"."
    );
    assert_eq!(final_err(&format!("c=cD10bHM=,{nonce},p=AAAA")).0, "28000");
    assert_eq!(final_err("c=biws,p=AAAA").1, "Expected attribute \"r\".");
    assert_eq!(
        final_err("c=biws,r=wrong,p=AAAA").1,
        "Nonce does not match."
    );
    assert!(
        final_err(&format!("c=biws,{nonce},p=!!!!"))
            .1
            .contains("Malformed proof")
    );
    assert!(
        final_err(&format!("c=biws,{nonce},p=AAAA"))
            .1
            .contains("Malformed proof")
    );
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
