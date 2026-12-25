use super::*;
use crate::parser::Unwatched;
use crate::stem::Language;

const ENGLISH: Configuration = Configuration::Of(Language::English);

fn asked(text: &str) -> Asked {
    let Ok(asked) = Asked::read(ENGLISH, text, Unwatched);
    asked
}

/// What it asks for, as a text: a phrase with a word's distance from the first, and how often.
fn shown(text: &str) -> Vec<String> {
    let asked = asked(text);
    let word = |(w, far): &(u32, u32)| {
        let word = String::from_utf8_lossy(&asked.words()[*w as usize]).into_owned();
        format!("{word}+{far}")
    };
    let phrase = |p: &Phrase| {
        let words: Vec<String> = p.words().iter().map(word).collect();
        format!("{} x{}", words.join(" "), p.times())
    };
    asked.phrases().iter().map(phrase).collect()
}

#[test]
fn words_count_alone_and_between_quotes_together() {
    assert_eq!(shown("Rats eat the rat"), ["eat+0 x1", "rat+0 x2"]);
    // A stop word takes a place, but none at an end.
    assert_eq!(
        shown("cats \"the cats of the hats, the\" \"cats\""),
        ["cat+0 x2", "cat+0 hat+3 x1"]
    );
    assert_eq!(shown("\"a cat\" b \"cats\" \"of\""), ["b+0 x1", "cat+0 x2"]);
    // A quote that nothing closes is none.
    assert_eq!(shown("fat \"big cat"), ["big+0 x1", "cat+0 x1", "fat+0 x1"]);
    assert_eq!(shown("\"fat cat\" \"rat"), ["fat+0 cat+1 x1", "rat+0 x1"]);
    for none in ["", "\"", "\"\"", "the", "\"of the\"", " , "] {
        assert_eq!(asked(none), Asked::default(), "{none}");
    }
}

fn found(asked: &Asked, text: &str) -> Found {
    let mut found = Found::default();
    let Ok(()) = found.read((ENGLISH, asked), text, Unwatched);
    found
}

#[test]
fn a_phrase_is_found_as_often_as_it_begins() {
    for (text, phrase, times) in [
        ("fat cats and fat cat", "\"fat cat\"", 2),
        ("fat big cat", "\"fat cat\"", 0),
        ("cat fat", "\"fat cat\"", 0),
        ("rat rat rat", "\"rat rat\"", 2),
        ("cats of the hats", "\"cat in a hat\"", 1),
        ("cats of hats", "\"cat in a hat\"", 0),
        ("one two three two three", "\"two three\"", 2),
    ] {
        let asked = asked(phrase);
        let found = found(&asked, text);
        let found = found.times(&asked.phrases()[0], (&mut 0, &mut Unwatched));
        assert_eq!(found, Ok(times), "{text}: {phrase}");
    }
}

fn counts(asked: &Asked, texts: &[&str]) -> Counts {
    let mut counts = Counts::new(asked.words().len());
    let mut text = Found::default();
    for t in texts {
        let Ok(()) = text.read((ENGLISH, asked), t, Unwatched);
        counts.add(&text);
    }
    counts
}

fn scores(query: &str, by: Weighing, texts: &[&str]) -> Vec<f64> {
    let asked = asked(query);
    let counts = counts(&asked, texts);
    let ranking = Ranking::new(ENGLISH, by, asked, counts);
    let score = |t: &&str| ranking.score(&found(&ranking.asked, t), Unwatched).unwrap();
    texts.iter().map(score).collect()
}

/// The scores that pg_textsearch's own tests expect.
#[test]
fn a_text_scores_as_in_pg_textsearch() {
    let texts = [
        "hello world example",
        "database system design",
        "hello database world",
    ];
    let round = |s: Vec<f64>| -> Vec<String> { s.iter().map(|s| format!("{s:.4}")).collect() };
    let by = Weighing::default();
    assert_eq!(
        round(scores("hello", by, &texts)),
        ["-0.4700", "0.0000", "-0.4700"]
    );
    let titles = ["hello title", "goodbye title", "neutral title"];
    assert_eq!(
        round(scores("hello", by, &titles)),
        ["-0.9808", "0.0000", "0.0000"]
    );
}

/// BM25 as the books have it, over texts too short for their lengths to be rounded.
#[test]
fn a_score_is_the_formula_s() {
    let texts = [
        "cat cat cat dog",
        "dog",
        "",
        "the of",
        "bird cat fish cow hen dog pig",
        "cow",
        "cat dog dog",
    ];
    for (k1, b) in [(1.2f32, 0.75f32), (0.1, 0.0), (10.0, 1.0)] {
        // Five texts count, with 16 lexemes; three have a cat, four a dog, one a dog behind a cat twice over.
        let idf = |with: f64| (1.0 + (5.0 - with + 0.5) / (with + 0.5)).ln();
        let (cat, dog) = (idf(3.0), idf(4.0));
        let (k, b_) = (f64::from(k1), f64::from(b));
        let part = |idf: f64, times: f64, length: f64| {
            let short = k * (1.0 - b_ + b_ * length / (16.0 / 5.0));
            idf * times * (k + 1.0) / (times + short)
        };
        let want = [
            part(2.0 * cat, 3.0, 4.0) + part(cat + dog, 1.0, 4.0),
            0.0,
            0.0,
            0.0,
            part(2.0 * cat, 1.0, 7.0),
            0.0,
            part(2.0 * cat, 1.0, 3.0) + part(cat + dog, 1.0, 3.0),
        ];
        let got = scores("cats \"cat dog\" cat", Weighing { k1, b }, &texts);
        for (got, want) in got.iter().zip(want) {
            assert!((got + want).abs() < 1e-5, "{got} is not -{want}");
            assert!(got.is_sign_positive() == (want == 0.0));
        }
    }
}

#[test]
fn a_length_is_kept_in_a_byte() {
    for exact in 0..=40 {
        assert_eq!(length(norm(exact)), exact);
    }
    for (is, kept) in [
        (41, 40),
        (42, 42),
        (56, 56),
        (59, 56),
        (1000, 984),
        (i32::MAX as u32, 2_013_265_944),
    ] {
        assert_eq!(length(norm(is)), kept, "{is}");
    }
    assert_eq!(norm(u32::MAX), u8::MAX);
    // Each byte is that of the shortest length it stands for.
    for byte in 0..=u8::MAX {
        assert_eq!(norm(length(byte)), byte);
        assert!(byte == 0 || norm(length(byte) - 1) == byte - 1);
    }
}

#[test]
fn a_ranking_comes_back_from_its_bytes() {
    for query in ["", "cat", "cats \"big dogs of war\" cat \"cat\" bird"] {
        let asked = asked(query);
        let words = asked.words().len() as u32;
        let counts = counts(&asked, &["cat dog", "bird"]);
        let by = Weighing { k1: 0.5, b: 0.25 };
        let ranking = Ranking::new(ENGLISH, by, asked, counts);
        let mut bytes = Vec::new();
        ranking.write(&mut bytes);
        assert_eq!(bytes.len(), ranking.stored_len());
        assert_eq!(Ranking::of_bytes(&bytes), Some(ranking));
        // Less than all of it is no ranking, and neither is more.
        for cut in 0..bytes.len() {
            assert_eq!(Ranking::of_bytes(&bytes[..cut]), None);
        }
        bytes.push(0);
        assert_eq!(Ranking::of_bytes(&bytes), None);
        // A word that is not in its list: the last phrase ends with one and its distance.
        if !query.is_empty() {
            let at = bytes.len() - 9;
            bytes[at..at + 4].copy_from_slice(&words.to_le_bytes());
            assert_eq!(Ranking::of_bytes(&bytes[..at + 8]), None);
        }
    }
}

/// Refuses all memory.
struct Full;

impl Watch for Full {
    type Stop = usize;

    fn hold(&mut self, bytes: usize) -> Result<(), usize> {
        Err(bytes)
    }

    fn go_on(&mut self) -> Result<(), usize> {
        Ok(())
    }
}

#[test]
fn memory_is_asked_for() {
    assert!(Asked::read(ENGLISH, "cat", Full).is_err());
    let words = asked("cat dog");
    let text = "cat ".repeat(1000);
    let mut some = Found::default();
    assert_eq!(some.read((ENGLISH, &words), &text, Full), Ok(()));
    let phrase = asked("\"cat dog\"");
    assert!(some.read((ENGLISH, &phrase), &text, Full).is_err());
    assert!(some.size() > 0);
}

/// Asks nothing but whether to go on, which it may not.
struct Ended;

impl Watch for Ended {
    type Stop = ();

    fn hold(&mut self, _: usize) -> Result<(), ()> {
        Ok(())
    }

    fn go_on(&mut self) -> Result<(), ()> {
        Err(())
    }
}

#[test]
fn a_phrase_that_begins_often_can_be_ended() {
    let long = asked(&format!("\"{}dog\"", "cat ".repeat(300)));
    let counts = Counts::new(long.words().len());
    let ranking = Ranking::new(ENGLISH, Weighing::default(), long, counts);
    let score = |text: &str, watch: Ended| ranking.score(&found(&ranking.asked, text), watch);
    assert_eq!(score("cat dog", Ended), Ok(0.0));
    let text = format!("{}dog", "cat ".repeat(1_000));
    assert_eq!(score(&text, Ended), Err(()));
    // So can many, each of which is short and begins once.
    let pairs: Vec<_> = (0..100).map(|i| format!("\"a{i} b{i}\"")).collect();
    let many = asked(&format!("cat {}", pairs.join(" ")));
    let counts = Counts::new(many.words().len());
    let ranking = Ranking::new(ENGLISH, Weighing::default(), many, counts);
    let text = format!("{}{}", "cat ".repeat(1_000), pairs.join(" "));
    assert_eq!(ranking.score(&found(&ranking.asked, &text), Ended), Err(()));
}
