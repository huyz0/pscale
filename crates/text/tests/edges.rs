//! Values as large as may be, and a byte more. Recorded from Postgres 17 by `scripts/text-values.py 1 2`,
//! whose cases are too large for a file.

use pscale_text::dictionary::{Configuration, Room};
use pscale_text::headline::{Headliner, Options};
use pscale_text::parser::Unwatched;
use pscale_text::query::{self, Query};
use pscale_text::ranking::Asked;
use pscale_text::search::finds;
use pscale_text::vector::{self, Vector, change};
use pscale_text::{Message, Refused};

type Answer = Result<Vec<u8>, String>;

const FULL: &str = "54000 string is too long for tsvector (1048576 bytes, max 1048575 bytes)";
const EXCEEDED: &str = "XX000 invalid tsvector: maximum total lexeme length exceeded";

fn made(make: impl FnOnce(&mut Vec<u8>) -> Result<(), Refused>) -> Answer {
    let mut out = vec![];
    match make(&mut out) {
        Ok(()) => Ok(out),
        Err(e) => Err(format!("{} {}", e.state, e.message)),
    }
}

/// 512 words of 2,046 bytes, and these.
fn words(more: &[usize]) -> Vec<String> {
    let full = (0..512).map(|n| format!("{n:05}{}", "x".repeat(2041)));
    let more = more.iter().zip(["x", "y", "z"]);
    full.chain(more.map(|(n, with)| with.repeat(*n))).collect()
}

/// The binary form of words without places.
fn vector_message<S: AsRef<[u8]>>(words: &[S]) -> Vec<u8> {
    let mut out = (words.len() as u32).to_be_bytes().to_vec();
    for word in words {
        out.extend([word.as_ref(), &[0; 3]].concat());
    }
    out
}

/// The binary form of words that are all to be there.
fn query_message<S: AsRef<[u8]>>(words: &[S]) -> Vec<u8> {
    let mut out = (2 * words.len() as u32 - 1).to_be_bytes().to_vec();
    out.extend([2, 2].repeat(words.len() - 1));
    for word in words {
        out.extend([&[1, 0, 0], word.as_ref(), &[0]].concat());
    }
    out
}

fn received(message: &[u8]) -> Answer {
    made(|out| vector::receive(&mut Message::new(message), out))
}

fn asked(message: &[u8]) -> Answer {
    made(|out| query::receive(&mut Message::new(message), out))
}

#[test]
fn a_vector_of_as_many_bytes_as_may_be() {
    for more in [
        &[1023][..],
        &[1023, 1],
        &[1023, 1, 1],
        &[1024],
        &[1024, 1],
        &[1024, 1, 1],
    ] {
        let words = words(more);
        let read = made(|out| vector::read(&words.join(" "), out));
        let sent = received(&vector_message(&words));
        if more == [1023] {
            assert_eq!(Vector::new(&read.clone().unwrap()).len(), 513);
            assert_eq!(read, sent);
        } else {
            assert_eq!(read, Err(FULL.into()), "{more:?}");
            assert_eq!(sent, Err(EXCEEDED.into()), "{more:?}");
        }
    }
}

#[test]
fn a_query_of_as_many_bytes_as_may_be() {
    let read = |words: &[String]| made(|out| query::read(&words.join(" & "), out).map(drop));
    let most = words(&[510, 1]);
    assert!(read(&most).is_ok());
    assert!(asked(&query_message(&most)).is_ok());
    let more = words(&[511, 1]);
    let refused = read(&more).unwrap_err();
    assert!(refused.starts_with("54000 value is too big in tsquery: \"00000xx"));
    let refused = asked(&query_message(&more)).unwrap_err();
    assert_eq!(
        refused,
        "XX000 invalid tsquery: total operand length exceeded"
    );
}

#[test]
fn a_lexeme_of_as_many_bytes_as_may_be() {
    let longest = |n: usize| {
        let word = "x".repeat(n);
        let array = [Some(word.as_bytes())];
        [
            made(|out| change::of_lexemes(&array, out)).is_ok(),
            received(&vector_message(&[&word])).is_ok(),
            asked(&query_message(&[&word])).is_ok(),
        ]
    };
    assert_eq!(longest(2046), [true; 3]);
    assert_eq!(longest(2047), [true; 3]);
    assert_eq!(longest(2048), [false; 3]);
}

#[test]
fn as_many_places_and_words_as_may_be() {
    let places = |n: u16| {
        let mut message = b"\0\0\0\x01a\0".to_vec();
        message.extend(n.to_be_bytes());
        message.extend((1..=n).flat_map(u16::to_be_bytes));
        received(&message).map(|v| Vector::new(&v).places(0).len())
    };
    assert_eq!(places(256), Ok(256));
    let refused = "XX000 unexpected number of tsvector positions";
    assert_eq!(places(257), Err(refused.into()));
    // It then misses the words.
    assert!(
        received(&0xf_ffffu32.to_be_bytes())
            .unwrap_err()
            .starts_with("08P01")
    );
    let refused = "XX000 invalid size of tsvector";
    assert_eq!(received(&0x10_0000u32.to_be_bytes()), Err(refused.into()));
    let most = 0x3fff_ffffu32 / 12;
    assert!(asked(&most.to_be_bytes()).unwrap_err().starts_with("08P01"));
    let refused = "XX000 invalid size of tsquery";
    assert_eq!(asked(&(most + 1).to_be_bytes()), Err(refused.into()));
}

/// Places are counted with the bytes of the words, each list at an even one.
#[test]
fn a_vector_of_as_many_bytes_with_places() {
    // 510 words of 2,046 bytes and 3 places, 2,054 bytes each, and then one without places.
    let message = |last: usize| {
        let mut out = 511u32.to_be_bytes().to_vec();
        for n in 0..510 {
            out.extend(format!("{n:05}{}", "x".repeat(2041)).bytes());
            out.extend(b"\0\0\x03\0\x01\0\x02\0\x03");
        }
        out.extend([&b"y".repeat(last)[..], &[0; 3]].concat());
        out
    };
    let most = 1_048_575 - 510 * 2054;
    assert!(received(&message(most)).is_ok());
    assert_eq!(received(&message(most + 1)), Err(EXCEEDED.into()));
}

#[test]
fn marks_of_as_many_bytes_as_may_be() {
    let read = |n: usize| {
        let text = format!("StartSel={}", "x".repeat(n));
        let options = Options::read(&text, |_| Err(()), |_| (), Unwatched);
        options.ok().unwrap().is_ok()
    };
    assert!(read(32_767) && !read(32_768));
}

#[test]
fn a_query_rewritten_to_more_bytes_than_may_be() {
    let read = |text: &str| made(|out| query::read(text, out).map(drop)).unwrap();
    let all: Vec<_> = (0..500).map(|n| format!("(a <-> b{n})")).collect();
    let (all, a) = (read(&all.join(" | ")), read("a"));
    let rewrite = |new: usize| {
        let new = read(&vec!["x".repeat(new); 2].join(" & "));
        let [q, a, new] = [&all, &a, &new].map(|q| Query::new(q));
        query::rewrite(q, a, new, Unwatched, &mut vec![]).is_ok()
    };
    assert!(rewrite(1_000));
    assert!(!rewrite(2_046));
}

/// A word that is too long is left out, for which Postgres has a notice.
#[test]
fn a_word_left_out_is_told() {
    let (simple, room) = (Configuration::Simple, &mut Room::default());
    for (n, long) in [(2_047, false), (2_048, true)] {
        let (text, out) = (format!("a{} b", "x".repeat(n - 1)), &mut vec![]);
        let quoted = format!("'{text}'");
        let read = query::read_with(simple, &quoted, room, Unwatched, out);
        assert_eq!(read.unwrap().long, long);
        let read = query::read_plain(simple, &text, true, room, Unwatched, out);
        assert_eq!(read.unwrap().long, long);
        let read = query::read_web(simple, &text, room, Unwatched, out);
        assert_eq!(read.unwrap().long, long);
    }
}

/// Nor is one looked for in a headline or a ranking.
#[test]
fn a_word_too_long_to_be_found() {
    for (n, there) in [(2_047, true), (2_048, false)] {
        let text = format!("b {}", "x".repeat(n));
        let Ok(asked) = Asked::read(Configuration::Simple, &text, Unwatched);
        assert_eq!(asked.words().len(), 1 + usize::from(there));
        let q = made(|out| query::read("x:*", out).map(drop)).unwrap();
        let options = Options::read("", |_| Err(()), |_| (), Unwatched);
        let options = options.ok().unwrap().unwrap();
        let (mut headliner, mut out) = (Headliner::default(), vec![]);
        let q = Query::new(&q);
        let Ok(()) = headliner.choose(Configuration::Simple, &text, q, &options, Unwatched);
        headliner.write(&text, &options, &mut out);
        assert_eq!(out.windows(3).any(|w| w == b"<b>"), there);
    }
}

/// Places go on from text to text of a document, up to the last one there is, and a new document starts anew.
#[test]
fn a_document_after_a_long_one() {
    let q = made(|out| query::read("a <-> b", out).map(drop)).unwrap();
    let options = Options::read(
        "MaxWords=2, MinWords=1",
        |n| n.parse().map_err(drop),
        |_| (),
        Unwatched,
    );
    let options = options.ok().unwrap().unwrap();
    let mut headliner = Headliner::default();
    let shown = |headliner: &mut Headliner, text: &str| {
        let mut out = vec![];
        let Ok(()) = headliner.choose(
            Configuration::Simple,
            text,
            Query::new(&q),
            &options,
            Unwatched,
        );
        headliner.write(text, &options, &mut out);
        String::from_utf8(out).unwrap()
    };
    let text = "c b c c a c c a b";
    let first = shown(&mut headliner, text);
    assert_eq!(first, "<b>a</b> <b>b</b>");
    shown(&mut headliner, &"c ".repeat(17_000));
    // Its words are all at the last place, so no phrase is there.
    assert_ne!(shown(&mut headliner, text), first);
    headliner.start();
    assert_eq!(shown(&mut headliner, text), first);
}

/// Only the binary form can say it. Postgres 17's answers.
#[test]
fn a_phrase_does_not_end_at_place_0() {
    let vector = |places: &[u16]| {
        let mut message = 3_u32.to_be_bytes().to_vec();
        for (word, places) in [(b"a\0", places), (b"b\0", places), (b"c\0", &[1])] {
            message.extend(word);
            message.extend((places.len() as u16).to_be_bytes());
            message.extend(places.iter().flat_map(|p| p.to_be_bytes()));
        }
        received(&message).unwrap()
    };
    let (alone, not_alone) = (vector(&[0]), vector(&[0, 2]));
    for (asked, answers) in [
        ("a <0> b", [false, true]),
        ("a <0> b <-> c", [false, false]),
        ("a <0> a", [false, true]),
        ("a <-> c", [true, true]),
        ("!(a <0> b)", [true, false]),
        ("a <0> a:*", [false, true]),
    ] {
        let query = made(|out| query::read(asked, out).map(drop)).unwrap();
        let found = [&alone, &not_alone]
            .map(|v| finds(Vector::new(v), Query::new(&query), Unwatched).unwrap());
        assert_eq!(found, answers, "{asked}");
    }
}
