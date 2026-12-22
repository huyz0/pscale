//! Known answers from the published documents, written as hex here and never
//! computed by the code under test, plus tamper and separation tests.

use pscale_sim::Entropy;

use crate::*;

pub(crate) fn hex(s: &str) -> Vec<u8> {
    let s: String = s.split_whitespace().collect();
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn key(byte: u8) -> Key {
    Key::from_bytes([byte; KEY_LEN])
}

#[test]
fn sha256_matches_fips_180_4_abc() {
    let want = hex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert_eq!(sha256(b"abc").to_vec(), want);
}

/// FIPS 180-4's example message under the other digests.
#[test]
fn sha2_family_matches_fips_180_4_abc() {
    assert_eq!(
        sha224(b"abc").to_vec(),
        hex("23097d223405d8228642a477bda255b32aadbce4bda0b3f7e36c9da7")
    );
    assert_eq!(
        sha384(b"abc").to_vec(),
        hex(
            "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"
        )
    );
    assert_eq!(
        sha512(b"abc").to_vec(),
        hex(
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        )
    );
}

#[test]
fn streaming_sha256_equals_one_shot_for_every_split() {
    let data: Vec<u8> = (0..300u32).map(|i| (i * 7 + 3) as u8).collect();
    let whole = sha256(&data);
    for split in 0..=data.len() {
        let mut s = Sha256::default();
        s.update(&data[..split]);
        s.update(&data[split..]);
        assert_eq!(s.finish(), whole, "split at {split}");
    }
}

#[test]
fn hmac_matches_rfc_4231_case_2() {
    let want = hex("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    assert_eq!(
        hmac_sha256(b"Jefe", b"what do ya want for nothing?").to_vec(),
        want
    );
}

#[test]
fn hmac_verify_accepts_the_tag_and_refuses_any_other() {
    let mac = MacKey::new(&key(7));
    let tag = mac.sign(b"manifest epoch 9");
    assert_eq!(mac.verify(b"manifest epoch 9", &tag), Ok(()));
    let mut bad = tag;
    bad[31] ^= 1;
    assert_eq!(mac.verify(b"manifest epoch 9", &bad), Err(CryptoError));
    assert_eq!(mac.verify(b"manifest epoch 8", &tag), Err(CryptoError));
    assert_eq!(
        mac.verify(b"manifest epoch 9", &tag[..16]),
        Err(CryptoError)
    );
}

#[test]
fn hkdf_matches_rfc_5869_case_1() {
    let ikm = hex("0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b");
    let salt = hex("000102030405060708090a0b0c");
    let info = hex("f0f1f2f3f4f5f6f7f8f9");
    let want =
        hex("3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865");
    let mut out = vec![0u8; 42];
    hkdf_sha256(&ikm, &salt, &[&info], &mut out).unwrap();
    assert_eq!(out, want);
}

#[test]
fn hkdf_refuses_an_output_past_255_blocks() {
    let mut out = vec![0u8; 255 * 32 + 1];
    assert_eq!(hkdf_sha256(b"k", b"", &[], &mut out), Err(CryptoError));
}

#[test]
fn derived_keys_are_deterministic_and_separated() {
    let dek = key(1);
    assert_eq!(sst_key(&dek, 42), sst_key(&dek, 42));
    assert_ne!(sst_key(&dek, 42), sst_key(&dek, 43));
    assert_ne!(sst_key(&dek, 42), sst_key(&key(2), 42));
    let e = log_key(&dek, 1, 2, 3);
    assert_eq!(e, log_key(&dek, 1, 2, 3));
    assert_ne!(e, log_key(&dek, 9, 2, 3));
    assert_ne!(e, log_key(&dek, 1, 9, 3));
    assert_eq!(e, log_key(&dek, 1, 2, crate::LOG_RUN - 1), "one run");
    assert_ne!(e, log_key(&dek, 1, 2, crate::LOG_RUN));
    assert_ne!(dek.derive(b"x", &[b"ab"]), dek.derive(b"y", &[b"ab"]));
    // The same bytes split differently are different derivations.
    assert_ne!(
        dek.derive(b"x", &[b"ab", b"c"]),
        dek.derive(b"x", &[b"a", b"bc"])
    );
    assert_ne!(dek.derive(b"xa", &[b"b"]), dek.derive(b"x", &[b"ab"]));
    assert_ne!(
        dek.derive(b"x", &[]),
        dek,
        "a derived key is not its parent"
    );
    // Every label security.md §3.1 names gives its own key for the same inputs.
    let id = [7u8; 16];
    let labelled: Vec<Key> = [&b"sst"[..], b"log", b"sst-dir", b"range"]
        .iter()
        .map(|label| dek.derive(label, &[&id]))
        .collect();
    for (i, a) in labelled.iter().enumerate() {
        for b in &labelled[i + 1..] {
            assert_ne!(a, b);
        }
    }
}

#[test]
fn sst_and_log_keys_never_collide_on_equal_bytes() {
    // An SST id whose 16 bytes equal an entry's (group, term) spelling.
    let dek = key(3);
    let id = (1u128 << 64) | 2;
    let entry = log_key(&dek, 1, 2, 0);
    assert_ne!(sst_key(&dek, id), entry);
    assert_ne!(
        dek.derive(b"sst", &[&1u64.to_be_bytes(), &2u64.to_be_bytes()]),
        sst_key(&dek, id)
    );
}

#[test]
#[should_panic(expected = "derivation inputs over 256 bytes")]
fn derive_refuses_inputs_past_its_bound() {
    key(1).derive(b"big", &[&[0u8; 250]]);
}

/// McGrew and Viega, "The Galois/Counter Mode of Operation", test case 14: a
/// zero 256-bit key, a zero 96-bit IV, one zero block, no AAD.
pub(crate) const TC14_CIPHERTEXT: &str = "cea7403d4d606b6e074ec5d3baf39d18";
pub(crate) const TC14_TAG: &str = "d0d1c8a799996bf0265b98b5d48ab919";

pub(crate) fn tc14_sealed() -> Vec<u8> {
    let mut sealed = hex(TC14_CIPHERTEXT);
    sealed.extend_from_slice(&hex(TC14_TAG));
    sealed
}

fn seeded(key: &Key, seed: u64) -> SeededAead {
    SeededAead::new(key, SeededRandom::new(Entropy::new(seed)))
}

#[test]
fn aes_gcm_opens_test_case_14() {
    let aead = seeded(&Key::from_bytes([0; KEY_LEN]), 0);
    let mut sealed = tc14_sealed();
    let plain = aead
        .open(Nonce::from_bytes([0; NONCE_LEN]), &[], &mut sealed)
        .unwrap();
    assert_eq!(plain, &[0u8; 16]);
}

fn seal_whole(aead: &mut impl Aead, aad: &[u8], plain: &[u8]) -> (Nonce, Vec<u8>) {
    let mut buf = plain.to_vec();
    let (nonce, tag) = aead.seal(aad, &mut buf).unwrap();
    buf.extend_from_slice(&tag);
    (nonce, buf)
}

#[test]
fn aes_gcm_round_trips_and_refuses_every_tampered_input() {
    let mut aead = seeded(&sst_key(&key(5), 77), 9);
    let (aad, plain) = (b"db 1 table 2 sst 77", b"block bytes");
    let (nonce, good) = seal_whole(&mut aead, aad, plain);
    assert_ne!(
        &good[..plain.len()],
        plain,
        "sealed bytes are not the plaintext"
    );

    let mut buf = good.clone();
    assert_eq!(aead.open(nonce, aad, &mut buf).unwrap(), plain);

    for i in 0..good.len() {
        let mut buf = good.clone();
        buf[i] ^= 0x01;
        assert_eq!(
            aead.open(nonce, aad, &mut buf),
            Err(CryptoError),
            "byte {i} flipped"
        );
    }
    let mut other = *nonce.as_bytes();
    other[11] ^= 1;
    let mut buf = good.clone();
    assert_eq!(
        aead.open(Nonce::from_bytes(other), aad, &mut buf),
        Err(CryptoError)
    );
    let mut buf = good.clone();
    assert_eq!(
        aead.open(nonce, b"db 1 table 2 sst 78", &mut buf),
        Err(CryptoError)
    );
    let mut buf = good.clone();
    assert_eq!(
        seeded(&key(6), 9).open(nonce, aad, &mut buf),
        Err(CryptoError)
    );
    let mut short = [0u8; TAG_LEN - 1];
    assert_eq!(aead.open(nonce, aad, &mut short), Err(CryptoError));
}

#[test]
fn seeded_aead_repeats_under_its_seed_and_never_reuses_a_nonce() {
    let k = key(2);
    let (a, b) = (seeded(&k, 4), seeded(&k, 4));
    let run = |mut aead: SeededAead| {
        (0..3)
            .map(|_| seal_whole(&mut aead, b"x", b"same bytes"))
            .collect::<Vec<_>>()
    };
    let (ra, rb) = (run(a), run(b));
    assert_eq!(ra, rb, "same seed, same nonces and bytes");
    assert_ne!(ra[0].0, ra[1].0, "each seal draws a new nonce");
    assert_ne!(run(seeded(&k, 5))[0], ra[0], "another seed, other bytes");
}

#[test]
fn nonce_bytes_round_trip() {
    let n = Nonce::from_bytes([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
    assert_eq!(Nonce::from_bytes(*n.as_bytes()), n);
}

#[test]
fn key_debug_prints_no_key_byte() {
    let k = Key::from_bytes([0xAB; KEY_LEN]);
    let shown = format!("{k:?}");
    assert_eq!(shown, "Key(..)");
    assert_eq!(k.expose_secret(), &[0xAB; KEY_LEN]);
}

#[test]
fn seeded_random_is_reproducible_and_seed_dependent() {
    let fill = |seed| {
        let mut buf = [0u8; 37];
        SeededRandom::new(Entropy::new(seed))
            .fill(&mut buf)
            .unwrap();
        buf
    };
    assert_eq!(fill(1), fill(1));
    assert_ne!(fill(1), fill(2));
    assert_ne!(fill(1), [0u8; 37]);
}

#[test]
fn error_says_only_that_it_failed() {
    assert_eq!(CryptoError.to_string(), "cryptographic operation failed");
}

#[cfg(not(feature = "fips"))]
#[test]
fn default_build_reports_fips_mode_without_panicking() {
    let _ = fips_mode();
}

#[cfg(feature = "fips")]
#[test]
fn fips_build_runs_in_approved_mode() {
    assert!(fips_mode());
}

#[test]
fn derivation_info_is_the_length_prefixed_format() {
    // The format is persisted (every SST and log record is encrypted under it),
    // so it is spelled out here byte by byte rather than taken from `derive`.
    let dek = key(4);
    let mut info = hex("00000003");
    info.extend_from_slice(b"sst");
    info.extend_from_slice(&hex("00000010 000000000000000000000000 0000002a"));
    let mut want = [0u8; KEY_LEN];
    hkdf_sha256(dek.expose_secret(), &[], &[&info], &mut want).unwrap();
    assert_eq!(sst_key(&dek, 42).expose_secret(), &want);

    let mut info = hex("00000003");
    info.extend_from_slice(b"log");
    info.extend_from_slice(&hex(
        "00000008 0000000000000001 00000008 0000000000000002 00000008 0000000000000003",
    ));
    hkdf_sha256(dek.expose_secret(), &[], &[&info], &mut want).unwrap();
    assert_eq!(log_key(&dek, 1, 2, 3 * 1024 + 5).expose_secret(), &want);
}

#[test]
fn pbkdf2_matches_rfc_7914_section_11() {
    // RFC 7914 §11, PBKDF2-HMAC-SHA256 (P="passwd", S="salt", c=1): the first 32 of its 64 bytes.
    let want = hex("55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc");
    let got = pbkdf2_hmac_sha256(b"passwd", b"salt", std::num::NonZeroU32::new(1).unwrap());
    assert_eq!(got.to_vec(), want);
}

#[test]
fn ct_eq_accepts_equal_and_refuses_any_difference() {
    assert!(ct_eq(b"abcdef", b"abcdef").is_ok());
    assert!(ct_eq(b"abcdef", b"abcdeg").is_err());
    assert!(ct_eq(b"abcdef", b"abcde").is_err());
    assert!(ct_eq(b"", b"x").is_err());
}
