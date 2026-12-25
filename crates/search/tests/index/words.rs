//! The rows that have lexemes, as `pscale_search::words` finds them.

use pscale_search::columns::NONE as ALONE;
use pscale_search::vectors::Change;
use pscale_search::words::{
    Answer, Found, Making, Most, Need, Search, Words, change, definition, having,
};
use pscale_search::{IndexError, SearchIndex};

use crate::near::sealed;

const NONE: [u32; 0] = [];
const ALL: Most = Most {
    share: 1,
    rows: 1000,
};

fn row(key: u32, words: &[&str]) -> Change {
    let words = words.iter().map(|w| w.as_bytes()).collect();
    change(&key.to_be_bytes(), Some(Words::Of(words)), ALONE)
}

/// Rows 0 to 99: each with its number, `even` or `odd`, and `ten` if it divides it; and one that cannot be read.
fn numbers() -> SearchIndex {
    let of = |n: u32| {
        let number = format!("n{n}");
        let parity = if n.is_multiple_of(2) { "even" } else { "odd" };
        let ten = if n.is_multiple_of(10) {
            &["ten"][..]
        } else {
            &[]
        };
        row(n, &[&[&*number, parity], ten].concat())
    };
    let unknown = change(&200u32.to_be_bytes(), Some(Words::Unknown), ALONE);
    let rows = (0..100).map(of).chain([unknown]).collect();
    sealed(&definition(&[]).unwrap(), rows)
}

fn found_with(
    index: &SearchIndex,
    ts: u64,
    need: &Need<'_>,
    most: Most,
    own: Vec<Change>,
) -> Option<Vec<u32>> {
    let mut own = [own, Vec::new()].into_iter();
    let search = Search {
        need,
        beside: &[],
        all_known: false,
        most,
    };
    let own = || Ok(own.next().unwrap());
    let mut found = Found::default();
    let is_all = having(index, ts, (&search, None), own, |_| Ok(()), &mut found).unwrap();
    if is_all == Answer::Many {
        return None;
    }
    assert!(found.of >= found.at.len());
    let (known, keys) = (found.known, found.keys);
    let number = |&(from, to): &(u32, u32)| {
        u32::from_be_bytes(keys[from as usize..to as usize].try_into().unwrap())
    };
    let mut found: Vec<_> = found.at.iter().map(number).collect();
    found.sort_unstable();
    assert_eq!(known, !found.contains(&200));
    Some(found)
}

/// The rows that are found beside the one that always is.
fn found(index: &SearchIndex, need: &Need<'_>) -> Vec<u32> {
    let mut found = found_with(index, 1, need, ALL, Vec::new()).unwrap();
    assert_eq!(found.pop(), Some(200), "{need:?}");
    found
}

fn word(w: &str) -> Need<'_> {
    Need::Word(w.as_bytes())
}

fn prefix(w: &str) -> Need<'_> {
    Need::Prefix(w.as_bytes())
}

#[test]
fn what_is_needed_is_what_is_found() {
    let index = numbers();
    let tens: Vec<u32> = (0..10).map(|n| n * 10).collect();
    assert_eq!(found(&index, &word("ten")), tens);
    assert_eq!(found(&index, &word("te")), NONE);
    assert_eq!(found(&index, &prefix("te")), tens);
    let nines: Vec<u32> = [9].into_iter().chain(90..100).collect();
    assert_eq!(found(&index, &prefix("n9")), nines);
    // The one that always is found begins with nothing too, and is one row more than there are.
    assert_eq!(found_with(&index, 1, &prefix(""), ALL, Vec::new()), None);
    let nothing = Need::All(vec![prefix(""), word("even")], vec![]);
    assert_eq!(found(&index, &nothing).len(), 50);
    let both = Need::All(vec![prefix("n9"), word("even")], vec![]);
    assert_eq!(found(&index, &both), [90, 92, 94, 96, 98]);
    let without = Need::All(vec![prefix("n9"), word("even")], vec![word("ten")]);
    assert_eq!(found(&index, &without), [92, 94, 96, 98]);
    let any = Need::Any(vec![word("n7"), without, word("n7")]);
    assert_eq!(found(&index, &any), [7, 92, 94, 96, 98]);
    assert_eq!(found(&index, &Need::Any(vec![])), NONE);
}

#[test]
fn more_than_a_share_or_a_number_of_the_rows_is_not_found() {
    let index = numbers();
    // With the row that is always found they are 11 of 101.
    let of = |share, rows| {
        let found = found_with(&index, 1, &word("ten"), Most { share, rows }, Vec::new());
        found.map(|f| f.len())
    };
    assert_eq!(of(9, 1000), Some(11));
    assert_eq!(of(10, 1000), None);
    assert_eq!(of(1, 11), Some(11));
    assert_eq!(of(1, 10), None);
    assert_eq!(of(0, 11), Some(11));
}

#[test]
fn own_writes_lie_over_what_is_committed() {
    let index = numbers();
    let later = vec![
        row(10, &["one"]),
        row(20, &[]),
        change(&30u32.to_be_bytes(), None, ALONE),
        change(&200u32.to_be_bytes(), None, ALONE),
    ];
    index.apply(2, later).unwrap();
    index.caught_up();
    let at = |ts, own| found_with(&index, ts, &word("ten"), ALL, own).unwrap();
    let before = [0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 200];
    assert_eq!(at(1, vec![]), before);
    assert_eq!(at(2, vec![]), [0, 40, 50, 60, 70, 80, 90]);
    let own = || {
        vec![
            row(30, &["ten"]),
            row(40, &["one"]),
            row(500, &["ten", "a"]),
        ]
    };
    assert_eq!(at(2, own()), [0, 30, 50, 60, 70, 80, 90, 500]);
    assert_eq!(at(2, vec![]), [0, 40, 50, 60, 70, 80, 90], "nobody else's");
    let stop = || Err(IndexError::Stopped);
    let search = Search {
        need: &word("ten"),
        beside: &[],
        all_known: false,
        most: ALL,
    };
    let failed = having(
        &index,
        2,
        (&search, None),
        stop,
        |_| Ok(()),
        &mut Found::default(),
    );
    assert!(matches!(failed, Err(IndexError::Stopped)));
}

/// The keys take what they are, not what as many as there may be would.
#[test]
fn a_search_asks_for_the_memory_that_it_takes() {
    let rows = (0..3000).map(|n| {
        let all: &[&str] = if n < 100 { &["all", "some"] } else { &["all"] };
        row(n, all)
    });
    let index = sealed(&definition(&[]).unwrap(), rows.collect());
    let ask = |need: &Need<'_>, limit: usize, found: &mut Found| {
        let mut most = 0;
        let hold = |bytes: usize| {
            most = bytes.max(most);
            if bytes > limit {
                return Err(IndexError::Memory);
            }
            Ok(())
        };
        let search = Search {
            need,
            beside: &[],
            all_known: true,
            most: Most {
                share: 1,
                rows: 3000,
            },
        };
        let own = || Ok(vec![]);
        (having(&index, 1, (&search, None), own, hold, found), most)
    };
    let numbers = |of: usize| (of + 1) * 12;
    let mut found = Found::default();
    let (all, some) = ask(&word("some"), usize::MAX, &mut found);
    assert!(all.unwrap() == Answer::Keys && found.at.len() == 100 && found.known);
    assert!(
        (100 * 12..=8192).contains(&(some - numbers(3000))),
        "{some}"
    );
    // Before it knows of any it holds what all of them may take.
    let (none, most) = ask(&word("none"), usize::MAX, &mut Found::default());
    assert_eq!((none.unwrap(), most), (Answer::Keys, numbers(3000)));
    // What was there before stays, and counts.
    let (all, most) = ask(&word("some"), usize::MAX, &mut found);
    assert!(all.unwrap() == Answer::Keys && found.at.len() == 200);
    assert!(most >= numbers(2900) + found.size(), "{most}");
    assert_eq!(
        ask(&word("all"), usize::MAX, &mut found).0.unwrap(),
        Answer::Many
    );
    let mut found = Found::default();
    let (all, most) = ask(&word("all"), usize::MAX, &mut found);
    assert!(all.unwrap() == Answer::Keys && found.at.len() == 3000);
    assert!(most > numbers(3000) + found.size() && most < numbers(3000) + 3 * 3000 * 12);
    for limit in [0, numbers(3000)] {
        let (failed, _) = ask(&word("all"), limit, &mut Found::default());
        assert!(matches!(failed, Err(IndexError::Memory)), "{limit}");
    }
    // Each prefix is a set of rows, and all are there at once.
    let three = Need::Any(vec![
        prefix("so"),
        Need::All(vec![word("some"), prefix("al")], vec![prefix("x")]),
    ]);
    let (all, most) = ask(&three, usize::MAX, &mut Found::default());
    assert!(all.unwrap() == Answer::Keys);
    assert_eq!(most - some, 3 * 3000 / 4);
}

/// Nobody looks for rows with unknown lexemes where there are none.
#[test]
fn rows_with_unknown_lexemes_are_looked_for_when_there_may_be_some() {
    let index = numbers();
    let of = |all_known| {
        let search = Search {
            need: &word("ten"),
            beside: &[],
            all_known,
            most: ALL,
        };
        let mut found = Found::default();
        let is_all = having(
            &index,
            1,
            (&search, None),
            || Ok(vec![]),
            |_| Ok(()),
            &mut found,
        );
        (is_all.unwrap() == Answer::Keys, found.at.len(), found.known)
    };
    assert_eq!((of(true), of(false)), ((true, 10, true), (true, 11, false)));
}

/// Rows are not made where one with unknown lexemes may be among them: whoever asks looks at it.
#[test]
fn rows_are_made_unless_some_have_unknown_lexemes() {
    let known = sealed(&definition(&[]).unwrap(), vec![row(1, &["ten"])]);
    let all = Need::All(vec![prefix("te"), prefix("t")], Vec::new());
    let ask = |index, all_known| {
        let search = Search {
            need: &all,
            beside: &[],
            all_known,
            most: ALL,
        };
        let making = Making {
            kinds: &[],
            columns: &[],
            keys: false,
        };
        let mut first = None;
        let hold = |bytes| {
            first.get_or_insert(bytes);
            Ok(())
        };
        let (search, found) = ((&search, Some(making)), &mut Found::default());
        let got = having(index, 1, search, || Ok(vec![]), hold, found).unwrap();
        (matches!(got, Answer::Made(_)), first.unwrap())
    };
    let some = numbers();
    // Each prefix is a set of rows: a bit for each, twice.
    assert_eq!(ask(&some, true), (true, 2 * (101 / 4)));
    assert!(!ask(&some, false).0);
    assert!(ask(&known, false).0);
}
