//! The rows whose texts rank best, as `pscale_search::ranked` finds them.

use std::collections::BTreeMap;

use pscale_search::columns::NONE;
use pscale_search::ranked::{
    Asked, Change, Counts, Ranking, Weighing, best, change, counts, definition,
};
use pscale_search::{IndexError, SearchIndex};
use pscale_text::dictionary::Configuration;
use pscale_text::parser::Unwatched;
use pscale_text::ranking::Found;
use pscale_text::stem::Language;

use crate::near::sealed;
use crate::rows::Rng;

const ENGLISH: Configuration = Configuration::Of(Language::English);

/// The texts by key.
type Texts = BTreeMap<u32, String>;

fn asked(query: &str) -> Asked {
    let Ok(asked) = Asked::read(ENGLISH, query, Unwatched);
    asked
}

fn row((n, text): (&u32, &String)) -> Change {
    change(&n.to_be_bytes(), ENGLISH, Some(text), NONE)
}

fn found(asked: &Asked, text: &str) -> Found {
    let mut found = Found::default();
    let Ok(()) = found.read((ENGLISH, asked), text, Unwatched);
    found
}

/// What the texts have, counted one by one.
fn counted(asked: &Asked, texts: &Texts) -> Counts {
    let mut counts = Counts::new(asked.words().len());
    texts.values().for_each(|t| counts.add(&found(asked, t)));
    counts
}

/// Two lists of changes at once, each once.
fn pieces(own: Vec<Change>) -> impl FnMut() -> Result<Vec<Change>, IndexError> {
    let mut pieces = [own, Vec::new()].into_iter();
    move || Ok(pieces.next().unwrap())
}

/// Random texts of few words, of which some are stop words.
fn text(rng: &mut Rng) -> String {
    let words = [
        "cat", "cats", "dog", "bird", "of", "the", "bat", "ant", "cow", "running",
    ];
    // Some long ones, whose lengths are not kept exactly.
    let n = if rng.one_in(8) {
        rng.next(300)
    } else {
        rng.next(12)
    };
    let word = |_| words[(rng.next(10) * rng.next(10) / 10) as usize];
    (0..n).map(word).collect::<Vec<_>>().join(" ")
}

const QUERIES: [&str; 9] = [
    "cat",
    "dogs run",
    "\"cat dog\"",
    "\"cats of the dog\" bird",
    "cat cat bird \"dog dog\" \"dog dog\"",
    "ant unknown",
    "\"dog unknown\" cow",
    "unknown",
    "",
];

/// The best rows score as the rows themselves say, to the last bit, and none is better.
fn check(
    index: &SearchIndex,
    ts: u64,
    texts: &Texts,
    own: &dyn Fn() -> Vec<Change>,
    is_exact: bool,
) {
    for query in QUERIES {
        let asked = asked(query);
        let counts = counts(index, ts, &asked, pieces(own())).unwrap();
        let least = counted(&asked, texts);
        assert!(counts.texts >= least.texts && counts.lexemes >= least.lexemes);
        if is_exact {
            assert_eq!(counts, least, "{query}");
        }
        // Counts from before a merge are not those of the index: here one has more texts, the more of a word the later it is asked for.
        let more = counts.with.iter().zip(1..).map(|(n, at)| n * at);
        let before = Counts {
            texts: counts.texts * 9,
            lexemes: counts.lexemes * 5,
            with: more.collect(),
        };
        for (k1, b, counts) in [
            (1.2, 0.75, &counts),
            (0.5, 0.3, &counts),
            (1.2, 0.75, &before),
            (0.9, 0.4, &before),
        ] {
            let ranking = Ranking::new(ENGLISH, Weighing { k1, b }, asked.clone(), counts.clone());
            let score = |t: &String| ranking.score(&found(&asked, t), Unwatched).unwrap();
            let mut want: Vec<f64> = texts.values().map(score).filter(|s| *s < 0.0).collect();
            want.sort_by(f64::total_cmp);
            for most in [3, 1000] {
                let keys = best(index, ts, (&ranking, &[], most), pieces(own())).unwrap();
                let number = |k: &Vec<u8>| u32::from_be_bytes(k[..].try_into().unwrap());
                let numbers: Vec<u32> = keys.iter().map(number).collect();
                let got: Vec<f64> = numbers.iter().map(|n| score(&texts[n])).collect();
                assert_eq!(
                    got,
                    want[..most.min(want.len())],
                    "{query} {k1} {b} {counts:?}"
                );
            }
        }
    }
}

#[test]
fn the_best_rows_are_those_that_score_best() {
    for seed in 0..6 {
        let mut rng = Rng(seed * 2 + 1);
        let mut texts: Texts = (0..200).map(|n| (n, text(&mut rng))).collect();
        let index = sealed(&definition(&[]).unwrap(), texts.iter().map(row).collect());
        check(&index, 1, &texts, &Vec::new, true);
        // Some rows change, some go and some come: the ones before count still.
        let mut later = Vec::new();
        for n in (0..40).map(|n| n * 7) {
            if rng.one_in(3) {
                texts.remove(&n);
                later.push(change(&n.to_be_bytes(), ENGLISH, None, NONE));
            } else {
                texts.insert(n, text(&mut rng));
                later.push(row((&n, &texts[&n])));
            }
        }
        index.apply(2, later).unwrap();
        index.caught_up();
        check(&index, 2, &texts, &Vec::new, false);
        // A transaction's own rows.
        let mut mine = texts.clone();
        let own: Texts = (190..260).map(|n| (n, text(&mut rng))).collect();
        mine.extend(own.clone());
        mine.remove(&5);
        let own = || {
            let gone = change(&5u32.to_be_bytes(), ENGLISH, None, NONE);
            own.iter().map(row).chain([gone]).collect()
        };
        check(&index, 2, &mine, &own, false);
        check(&index, 2, &texts, &Vec::new, false);
    }
}

#[test]
fn a_search_that_is_stopped_says_so() {
    let index = sealed(&definition(&[]).unwrap(), vec![row((&1, &"cat".into()))]);
    let stop = || Err(IndexError::Stopped);
    let asked = asked("cat");
    let failed = counts(&index, 1, &asked, stop);
    assert!(matches!(failed, Err(IndexError::Stopped)));
    let ranking = Ranking::new(ENGLISH, Weighing::default(), asked, Counts::new(1));
    let failed = best(&index, 1, (&ranking, &[], 1), stop);
    assert!(matches!(failed, Err(IndexError::Stopped)));
}

/// What a text leaves behind does not get into the next one, and a long one is not held on to.
#[test]
fn texts_are_read_one_by_one() {
    let long = "zebra ".repeat(100_000);
    let rows = [(1, long), (2, "cat".into()), (3, String::new())];
    let index = sealed(
        &definition(&[]).unwrap(),
        rows.iter().map(|(n, t)| row((n, t))).collect(),
    );
    let counts = counts(&index, 1, &asked("cat zebra"), pieces(Vec::new())).unwrap();
    let want = Counts {
        texts: 2,
        lexemes: 100_001,
        with: vec![1, 1],
    };
    assert_eq!(counts, want);
}
