//! Conditions over the columns that an index has beside, against a list of the rows.

use std::collections::BTreeMap;

use pscale_search::columns::{Column, Condition, Kind, MOST_BYTES, Test, Value};
use pscale_search::ranked::{self, Asked, Ranking, Weighing};
use pscale_search::vectors::{self, Change, Near, Nearest, Similarity};
use pscale_search::words::{self, Answer, Found, Making, Most, Need, Search, Words};
use pscale_search::{IndexError, SearchIndex};
use pscale_text::dictionary::Configuration;
use pscale_text::parser::Unwatched;

use crate::near::sealed;
use crate::rows::Rng;

const KINDS: [Kind; 3] = [Kind::Ordered, Kind::Equal, Kind::Kept];
const WORDS: [&str; 3] = ["cat", "dog", "fish"];
const SIMPLE: Configuration = Configuration::Simple;

#[derive(Clone, Debug)]
struct Row {
    words: Vec<&'static str>,
    vector: Option<Vec<f32>>,
    number: Option<i64>,
    text: Option<Vec<u8>>,
}

impl Row {
    fn random(rng: &mut Rng) -> Row {
        let ends = [i64::MIN, -1, 0, 1, 2, i64::MAX];
        let texts = [0, 1, 2, MOST_BYTES, MOST_BYTES + 1, MOST_BYTES + 2];
        let some = |rng: &mut Rng| !rng.one_in(5);
        Row {
            words: WORDS.into_iter().filter(|_| rng.one_in(2)).collect(),
            vector: some(rng).then(|| vec![rng.next(9) as f32 - 4.0, rng.next(9) as f32]),
            number: some(rng).then(|| ends[rng.next(6) as usize]),
            text: some(rng).then(|| vec![b'x'; texts[rng.next(6) as usize]]),
        }
    }

    fn holds(&self, c: &Condition) -> bool {
        match (&c.test, c.column) {
            (Test::Within(of), _) => {
                let within = |n| of.iter().any(|&(from, to)| from <= n && n <= to);
                self.number.is_some_and(within)
            }
            // Of a long one nobody can tell.
            (Test::Among(of), _) => {
                let among = |t: &Vec<u8>| t.len() > MOST_BYTES || of.contains(t);
                self.text.as_ref().is_some_and(among)
            }
            (Test::IsNull, 0) => self.number.is_none(),
            (Test::NotNull, 0) => self.number.is_some(),
            (Test::IsNull, _) => self.text.is_none(),
            (Test::NotNull, _) => self.text.is_some(),
        }
    }
}

/// Some conditions, none of them now and then.
fn conditions(rng: &mut Rng) -> Vec<Condition> {
    let one = |rng: &mut Rng| {
        let mut number = || [i64::MIN, -5, 0, 1, i64::MAX][rng.next(5) as usize];
        let ranges = [(number(), number()), (number(), number())];
        let texts = [0, 1, 5, MOST_BYTES, MOST_BYTES + 1].map(|n| vec![b'x'; n]);
        let (test, column) = match rng.next(8) {
            0..3 => (Test::Within(ranges[..rng.next(3) as usize].to_vec()), 0),
            3..6 => (Test::Among(texts[rng.next(5) as usize..].to_vec()), 1),
            6 => (Test::IsNull, rng.next(3) as usize),
            _ => (Test::NotNull, rng.next(3) as usize),
        };
        Condition { column, test }
    };
    (0..rng.next(3) as usize).map(|_| one(rng)).collect()
}

/// The three kinds of index, over the same rows.
struct Three {
    words: SearchIndex,
    ranked: SearchIndex,
    vectors: SearchIndex,
}

type Rows = BTreeMap<u32, Row>;

/// What `written` is to each index, `None` for a row that is gone.
fn changes(written: &[(u32, Option<Row>)]) -> [Vec<Change>; 3] {
    let mut all = [Vec::new(), Vec::new(), Vec::new()];
    for (n, row) in written {
        let key = &n.to_be_bytes();
        let Some(row) = row else {
            all.iter_mut()
                .for_each(|a| a.push(Change::delete(&key[..])));
            continue;
        };
        let text = row.text.as_deref().map_or(Value::Null, Value::Bytes);
        let number = row.number.map_or(Value::Null, Value::Number);
        let beside = (&KINDS[..], &[number, text, text][..]);
        let lexemes = row.words.iter().map(|w| w.as_bytes()).collect();
        let prose = row.words.join(" ");
        all[0].push(words::change(key, Some(Words::Of(lexemes)), beside));
        all[1].push(ranked::change(key, SIMPLE, Some(&prose), beside));
        all[2].push(vectors::change(key, row.vector.clone(), beside));
    }
    all
}

fn number(key: &[u8]) -> u32 {
    u32::from_be_bytes(key.try_into().unwrap())
}

impl Three {
    fn new(rows: &[(u32, Option<Row>)]) -> Three {
        let [a, b, c] = changes(rows);
        let near = vectors::definition(2, Similarity::Euclidean, &KINDS).unwrap();
        Three {
            words: sealed(&words::definition(&KINDS).unwrap(), a),
            ranked: sealed(&ranked::definition(&KINDS).unwrap(), b),
            vectors: sealed(&near, c),
        }
    }

    fn apply(&self, ts: u64, rows: &[(u32, Option<Row>)]) {
        for (index, changes) in [&self.words, &self.ranked, &self.vectors]
            .into_iter()
            .zip(changes(rows))
        {
            index.apply(ts, changes).unwrap();
            index.caught_up();
        }
    }

    fn check(&self, ts: u64, rows: &Rows, own: &[(u32, Option<Row>)], beside: &[Condition]) {
        let own = changes(own);
        let pieces = |of: &Vec<Change>| {
            let mut pieces = [of.clone(), Vec::new()].into_iter();
            move || Ok(pieces.next().unwrap())
        };
        let hold = |r: &Row| beside.iter().all(|c| r.holds(c));
        let all: Vec<u32> = rows
            .iter()
            .filter(|(_, r)| hold(r))
            .map(|(n, _)| *n)
            .collect();

        let mut found = Found::default();
        let search = Search {
            need: &Need::Word(b"cat"),
            beside,
            all_known: true,
            most: Most {
                share: 1,
                rows: 10_000,
            },
        };
        assert!(
            words::having(
                &self.words,
                ts,
                (&search, None),
                pieces(&own[0]),
                |_| Ok(()),
                &mut found
            )
            .unwrap()
                == Answer::Keys
        );
        let keys = found
            .at
            .iter()
            .map(|&(from, to)| &found.keys[from as usize..to as usize]);
        let mut got: Vec<u32> = keys.map(number).collect();
        got.sort_unstable();
        let cats: Vec<u32> = all
            .iter()
            .copied()
            .filter(|n| rows[n].words.contains(&"cat"))
            .collect();
        assert_eq!(got, cats, "{beside:?}");
        let is_long = |n: &u32| rows[n].text.as_ref().is_some_and(|t| t.len() > MOST_BYTES);
        let asks = beside.iter().any(|c| matches!(c.test, Test::Among(_)));
        assert_eq!(
            found.known,
            !(asks && cats.iter().any(is_long)),
            "{beside:?}"
        );

        // The same rows by their columns, unless one has a value that is not there.
        for wanted in [&[][..], &[0], &[2, 0, 1]] {
            let mut held = 0;
            let hold = |bytes| {
                held = bytes;
                Ok(())
            };
            // More than it may find keys of.
            let most = Most { share: 1, rows: 0 };
            let search = (
                &Search { most, ..search },
                Some(Making {
                    kinds: &KINDS,
                    columns: wanted,
                    keys: wanted.len() != 1,
                }),
            );
            let mut none = Found::default();
            let own = pieces(&own[0]);
            let got = words::having(&self.words, ts, search, own, hold, &mut none).unwrap();
            assert!(none.at.is_empty());
            let reads = asks || wanted.len() > 1;
            if reads && cats.iter().any(is_long) {
                assert_eq!(got, Answer::Many, "{beside:?}");
                continue;
            }
            let Answer::Made(got) = got else {
                panic!("{got:?}")
            };
            if wanted.len() != 1 {
                let keys = (0..got.len).map(|at| number(got.keys.bytes_at(at).unwrap()));
                let mut keys: Vec<u32> = keys.collect();
                keys.sort_unstable();
                assert_eq!(keys, cats, "{beside:?}");
            }
            assert_eq!((got.len, got.columns.len()), (cats.len(), wanted.len()));
            let value = |c: &Column, at: usize| c.bytes_at(at).map(<[u8]>::to_vec);
            let mut found_: Vec<_> = (0..got.len)
                .map(|at| {
                    let one = |(c, &n): (&Column, &usize)| match n {
                        0 => (c.valid[at].then_some(c.numbers[at]), None),
                        _ => (None, value(c, at)),
                    };
                    got.columns.iter().zip(wanted).map(one).collect::<Vec<_>>()
                })
                .collect();
            let one = |r: &Row, &n: &usize| match n {
                0 => (r.number, None),
                _ => (None, r.text.clone()),
            };
            let of = |n: &u32| wanted.iter().map(|c| one(&rows[n], c)).collect();
            let mut want: Vec<Vec<_>> = cats.iter().map(of).collect();
            found_.sort_unstable();
            want.sort_unstable();
            assert_eq!(found_, want, "{beside:?}");
            assert!(held > 0 || cats.is_empty());
        }

        let Ok(asked) = Asked::read(SIMPLE, "cat fish", Unwatched);
        let counts = ranked::counts(&self.ranked, ts, &asked, pieces(&own[1])).unwrap();
        if ts == 1 && own[1].is_empty() {
            let texts = rows.values().filter(|r| !r.words.is_empty()).count();
            assert_eq!(counts.texts, texts as i64);
        }
        let by = Weighing { k1: 1.2, b: 0.75 };
        let ranking = Ranking::new(SIMPLE, by, asked, counts);
        let best = |beside: &[Condition]| {
            let found = ranked::best(
                &self.ranked,
                ts,
                (&ranking, beside, 10_000),
                pieces(&own[1]),
            );
            found.unwrap().iter().map(|k| number(k)).collect::<Vec<_>>()
        };
        let mut of_all = best(&[]);
        of_all.retain(|n| hold(&rows[n]));
        assert_eq!(best(beside), of_all, "{beside:?}");

        if beside.is_empty() {
            return;
        }
        let near = Near {
            vector: vec![0.0, 0.0],
            rows: 5,
            depth: 40,
            share: 1,
            beside: beside.to_vec(),
        };
        match vectors::nearest(&self.vectors, ts, &near, pieces(&own[2]), |_| Ok(())).unwrap() {
            Some(Nearest::All(keys)) => {
                let mut got: Vec<u32> = keys.iter().map(|k| number(k)).collect();
                got.sort_unstable();
                assert_eq!(got, all, "{beside:?}");
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn conditions_hold_for_the_found_that_are_found() {
    for seed in 1..=12 {
        let rng = &mut Rng(seed);
        let mut rows = Rows::new();
        let some = |rng: &mut Rng| -> Vec<(u32, Option<Row>)> {
            let written: BTreeMap<u32, _> = (0..1 + rng.next(60))
                .map(|_| {
                    let row = (!rng.one_in(5)).then(|| Row::random(rng));
                    (rng.next(90) as u32, row)
                })
                .collect();
            written.into_iter().collect()
        };
        let lay = |rows: &mut Rows, written: &[(u32, Option<Row>)]| {
            for (n, row) in written {
                match row {
                    Some(row) => rows.insert(*n, row.clone()),
                    None => rows.remove(n),
                };
            }
        };
        let first = some(rng);
        lay(&mut rows, &first);
        let index = Three::new(&first);
        for ts in 1..5 {
            if ts > 1 {
                let more = some(rng);
                index.apply(ts, &more);
                lay(&mut rows, &more);
            }
            for _ in 0..10 {
                index.check(ts, &rows, &[], &conditions(rng));
                let own = some(rng);
                let mut with = rows.clone();
                lay(&mut with, &own);
                index.check(ts, &with, &own, &conditions(rng));
            }
        }
    }
}

/// All rows of a part may meet each of several conditions: those a transaction gave one value, or one row alone.
#[test]
fn conditions_that_hold_for_all_of_a_part_lose_none() {
    let rng = &mut Rng(1);
    let mut some = |from: u32, to: u32, number: i64| -> Vec<(u32, Option<Row>)> {
        let row = |rng: &mut Rng| Row {
            number: Some(number),
            ..Row::random(rng)
        };
        (from..to).map(|n| (n, Some(row(rng)))).collect()
    };
    let first = some(0, 40, 1);
    let index = Three::new(&first);
    let last = some(40, 41, 2);
    index.apply(2, &last);
    let own = some(10, 30, i64::MAX);
    let mut rows = Rows::new();
    for (n, row) in first.iter().chain(&last).chain(&own) {
        rows.insert(*n, row.clone().unwrap());
    }
    for (from, to) in [(0, i64::MAX), (1, 1), (2, i64::MAX), (3, 4)] {
        let within = |from| Condition {
            column: 0,
            test: Test::Within(vec![(from, to)]),
        };
        index.check(2, &rows, &own, &[within(from), within(-5)]);
        index.check(2, &rows, &own, &[within(-5), within(-6), within(from)]);
    }
}

/// Where a condition leaves many rows, the nearest of them are looked for; the others count for nothing.
#[test]
fn the_nearest_of_many_found_that_a_condition_leaves_are_found() {
    let kinds = [Kind::Ordered];
    let row = |n: u32| {
        // One of three has the number 7: on a line, so that who is nearest is plain.
        let number = [Value::Number(if n.is_multiple_of(3) { 7 } else { 8 })];
        let vector = Some(vec![n as f32, 0.0]);
        vectors::change(&n.to_be_bytes(), vector, (&kinds, &number))
    };
    let of = vectors::definition(2, Similarity::Euclidean, &kinds).unwrap();
    let index = sealed(&of, (0..6000).map(row).collect());
    let mut held = 0;
    let mut look = |from: i64, rows: usize, share: usize| {
        let test = Test::Within(vec![(from, 7)]);
        let near = Near {
            vector: vec![3000.1, 0.0],
            rows,
            depth: 40,
            share,
            beside: vec![Condition { column: 0, test }],
        };
        let hold = |rows| {
            held += rows;
            Ok(())
        };
        let found = vectors::nearest(&index, 1, &near, || Ok(Vec::new()), hold).unwrap();
        let no_room = |_| Err(IndexError::Memory);
        let refused = vectors::nearest(&index, 1, &near, || Ok(Vec::new()), no_room);
        // Only all rows need more memory than the ones asked for.
        match &found {
            Some(Nearest::All(_)) => assert!(matches!(refused, Err(IndexError::Memory))),
            _ => assert_eq!(refused.unwrap(), found),
        }
        found
    };
    let Some(Nearest::First(keys)) = look(7, 5, 100) else {
        panic!("2,000 rows are too many to be given all");
    };
    let got: Vec<u32> = keys.iter().map(|k| number(k)).collect();
    assert_eq!(got, [3000, 3003, 2997, 3006, 2994]);
    // The share is of the rows that are left.
    assert_eq!(look(7, 20, 101), None);
    assert!(look(7, 20, 100).is_some());
    // Too few to be searched, but not more than one of `share` rows: all are given.
    let all = |found| matches!(found, Some(Nearest::All(keys)) if keys.len() == 2000);
    assert!(all(look(7, 667, 3)));
    assert!(!all(look(7, 666, 3)));
    assert_eq!(look(7, 700, 4), None);
    assert_eq!(look(8, 5, 1), Some(Nearest::All(Vec::new())));
    assert_eq!(held, 2000);
}

/// If there is no memory for the rows there may still be for their keys, and few rows are made before it asks.
#[test]
fn rows_that_are_too_much_are_found_by_their_keys() {
    let kinds = [Kind::Kept];
    let text = [Value::Bytes(&[b'x'; 1000])];
    let words = || Some(Words::Of(vec![b"cat"]));
    let row = |n: u32| words::change(&n.to_be_bytes(), words(), (&kinds, &text));
    let of = words::definition(&kinds).unwrap();
    let index = sealed(&of, (0..2000).map(row).collect());
    let need = Need::Word(b"cat");
    let search = Search {
        need: &need,
        beside: &[],
        all_known: true,
        most: Most {
            share: 1,
            rows: 2000,
        },
    };
    let find = |limit: usize| {
        let mut first = None;
        let hold = |bytes: usize| {
            // It begins with nothing.
            first = first.or((bytes > 0).then_some(bytes));
            match bytes > limit {
                true => Err(IndexError::Memory),
                false => Ok(()),
            }
        };
        let making = Making {
            kinds: &kinds,
            columns: &[0],
            keys: false,
        };
        let mut found = Found::default();
        let search = (&search, Some(making));
        let got = words::having(&index, 1, search, || Ok(Vec::new()), hold, &mut found);
        (got, found.at.len(), first.unwrap())
    };
    let (got, keys, first) = find(usize::MAX);
    assert!(matches!(got, Ok(Answer::Made(rows)) if rows.len == 2000) && keys == 0);
    assert!((32_000..200_000).contains(&first), "{first}");
    let (got, keys, _) = find(1 << 20);
    assert!(matches!(got, Ok(Answer::Keys)) && keys == 2000);
    assert!(matches!(find(1 << 10).0, Err(IndexError::Memory)));
}

/// Of each value its bytes, that it is there, and 8 bytes for a number or for where it ends.
#[test]
fn the_memory_that_columns_take_is_asked_for() {
    let kinds = [Kind::Ordered, Kind::Equal];
    let values = [Value::Number(1), Value::Bytes(&[b'x'; 100])];
    let words = || Some(Words::Of(vec![b"cat"]));
    let row = |n: u32| words::change(&n.to_be_bytes(), words(), (&kinds, &values));
    let index = sealed(
        &words::definition(&kinds).unwrap(),
        (0..2000).map(row).collect(),
    );
    let search = Search {
        need: &Need::Word(b"cat"),
        beside: &[],
        all_known: true,
        most: Most { share: 1, rows: 0 },
    };
    for (column, bytes) in [(0, 9), (1, 109)] {
        let making = Making {
            kinds: &kinds,
            columns: &[column],
            keys: false,
        };
        let mut most = 0;
        let hold = |bytes| {
            most = bytes;
            Ok(())
        };
        let (search, none) = ((&search, Some(making)), &mut Found::default());
        let got = words::having(&index, 1, search, || Ok(Vec::new()), hold, none).unwrap();
        assert!(matches!(got, Answer::Made(rows) if rows.len == 2000));
        // Three times, of vectors that have at most twice the room that they need.
        let least = 3 * bytes * 2000;
        assert!((least..=3 * least).contains(&most), "{column}: {most}");
    }
}
