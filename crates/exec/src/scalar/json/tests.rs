//! Limits of reading and printing; the rest is checked against Postgres in
//! `tests/json_oracle.rs`.

use super::get::{self, Step};
use super::{jsonb_in, jsonb_out, output};
use crate::error::SqlState;
use crate::func::kernel::Out;
use crate::memory::MemoryBudget;
use crate::scalar::eval::Env;
use crate::scalar::ops::{parse, to_text};
use crate::types::jsonb::{self, JsonbRef, MAX_DEPTH};
use crate::types::{Datum, SqlType};

fn nested(open: &str, close: &str, depth: usize) -> String {
    format!("{}1{}", open.repeat(depth), close.repeat(depth))
}

#[test]
fn a_text_nested_too_deep_is_refused() {
    let env = Env::default();
    for (open, close) in [("[", "]"), ("{\"a\":", "}")] {
        for ty in [SqlType::JSON, SqlType::JSONB] {
            assert!(parse(&nested(open, close, MAX_DEPTH), ty, &env).is_ok());
            let e = parse(&nested(open, close, MAX_DEPTH + 1), ty, &env).unwrap_err();
            assert_eq!(e.state, SqlState::StatementTooComplex);
            assert_eq!(&*e.message, "stack depth limit exceeded");
            assert!(e.hint.is_some());
        }
    }
}

/// Only containment needs a stack as deep as a document nests: a few MiB of
/// the 64 that a server's threads have.
#[test]
fn a_document_nested_as_deep_as_may_be_is_read_by_all() {
    for (open, close) in [("[", "]"), ("{\"a\":", "}")] {
        let read = |depth| match jsonb_in(&nested(open, close, depth), None).unwrap() {
            Datum::Jsonb(b) => b,
            _ => panic!("a document"),
        };
        let (a, b) = (read(MAX_DEPTH), read(MAX_DEPTH));
        assert!(JsonbRef::checked(&a).is_some());
        assert!(jsonb::compare(&a, &b).is_eq());
        let less = read(MAX_DEPTH - 1);
        assert!(!jsonb::equal(&a, &less));
        // As deep as a test's stack allows; `gateway/tests/oracle/json.txt` goes further.
        let (a, b, less) = (read(1000), read(1000), read(999));
        assert!(jsonb::contains(&a, &b) && !jsonb::contains(&a, &less));
    }
}

/// Each closing bracket is the one its container needs, however deep that is.
#[test]
fn containers_end_as_they_began() {
    let env = Env::default();
    for depth in [1, 3, 5, 31, 32, 33, 64, 65, 100] {
        let text = nested("{\"a\": [", "]}", depth);
        for ty in [SqlType::JSON, SqlType::JSONB] {
            let v = parse(&text, ty, &env).unwrap();
            let mut printed = String::new();
            to_text(&v, env.style, &mut printed);
            assert_eq!(printed, text);
            // One level's brackets the other way round.
            for level in [0, depth / 2, depth - 1] {
                let at = text.len() - 2 * (level + 1);
                let wrong = format!("{}}}]{}", &text[..at], &text[at + 2..]);
                let e = parse(&wrong, ty, &env).unwrap_err();
                assert!(e.detail.unwrap().contains("but found \"}\""), "{wrong}");
            }
        }
    }
}

/// `1e-16383` prints as sixteen thousand characters.
#[test]
fn a_long_text_is_counted_while_it_is_written() {
    let text = format!("[{}0]", "1e-16383,".repeat(1000));
    let Datum::Jsonb(b) = jsonb_in(&text, None).unwrap() else {
        panic!("a document");
    };
    let budget = MemoryBudget::new(1 << 20);
    let mut out = String::new();
    let e = jsonb_out(&b, Some(&budget), &mut out).unwrap_err();
    assert_eq!(e.state, SqlState::OutOfMemory);
    assert!(out.is_empty());
    jsonb_out(&b, None, &mut out).unwrap();
    assert_eq!(out.len(), 1000 * (16_385 + 2) + 3);
    let mut start = String::new();
    output(&b, 20_000, &mut start);
    assert!(start.len() < 100_000 && out.starts_with(&start) && start.len() > 16_000);
}

/// A stored `json` is checked to be UTF-8 alone, so damage may leave any
/// text: it is answered somehow, or refused.
#[test]
fn damaged_texts_are_looked_into_without_harm() {
    let whole = br#"{"a\u0041": [1, {"b": "x\\"}, "]"], "b" : null, "c":-1.5e3}"#;
    let steps = [Step::Key(b"b"), Step::Element(-1), Step::Element(1)];
    let look = |text: &[u8]| {
        for step in &steps {
            let mut out = Out::new(None);
            let _ = get::json(text, step, &mut out);
            let _ = get::json_text(text, step, &mut out);
        }
        let _ = (get::json_length(text), get::json_type(text));
    };
    for i in 0..whole.len() {
        look(&whole[..i]);
        look(&whole[i..]);
        for c in *b"\"\\{}[],: 1" {
            let mut text = whole.to_vec();
            text[i] = c;
            look(&text);
            look(&text[whole.len() / 2..]);
        }
    }
}
