//! The rows that indexes over words find, in place of all.

use std::sync::Mutex;

use super::ops::table;
use crate::error::Result;
use crate::expr::{BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::ops::{Context, KeyEnd, Matched, RowCursor, Sought, TableSource, build, collect};
use crate::plan::{IndexRef, KeyBound, Match, PhysicalPlan, SortKey, TableRef, WordsRef};
use crate::scalar::eval::{Env, eval_row};
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType, TypeKind};

const ROWS: i64 = 5_000;

/// The rows `(k, v)` with `v = k % 100`; an index finds those whose `v` is what it is asked for, and one row
/// more, since a search may find too much.
struct Words {
    source: MemSource,
    /// Whether the index serves.
    serves: bool,
    /// Whether it says that it finds no row too much.
    exact: bool,
    /// What was read: all rows, those of the other index, or what the index over words found.
    read: Mutex<Vec<String>>,
}

impl TableSource for Words {
    fn scan(&self, table: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        self.read.lock().unwrap().push("all".into());
        self.source.scan(table)
    }

    fn get(&self, table: &TableRef, key: &[Datum], row: &mut Vec<u8>) -> Result<bool> {
        self.source.get(table, key, row)
    }

    fn range(
        &self,
        table: &TableRef,
        index: &IndexRef,
        lo: Option<KeyEnd<'_>>,
        hi: Option<KeyEnd<'_>>,
    ) -> Result<Box<dyn RowCursor + Send>> {
        self.read.lock().unwrap().push("path".into());
        self.source.range(table, index, lo, hi)
    }

    fn matching(
        &self,
        table: &TableRef,
        any: &[Sought<'_>],
        _: Option<&[bool]>,
    ) -> Result<Option<Matched>> {
        let number =
            |q: &Datum| (0..100).find(|n| *q == eval_row(&word(*n), &[], &Env::default()).unwrap());
        let asked = any
            .iter()
            .map(|s| (s.index.id, number(&s.queries[0]).unwrap()));
        let asked: Vec<_> = asked.collect();
        self.read.lock().unwrap().push(format!("{asked:?}"));
        if !self.serves {
            return Ok(None);
        }
        let has = |i: &i64| asked.iter().any(|(_, n)| *n == i % 100);
        let rows: Vec<_> = (0..ROWS).filter(|i| *i == 77 || has(i)).map(row).collect();
        let mut found = MemSource::new();
        found.insert(table, &rows)?;
        Ok(Some(Matched {
            rows: found.scan(table)?,
            count: rows.len(),
            of: ROWS as usize,
            exact: self.exact,
            alone: false,
        }))
    }
}

/// The query for `n`.
fn word(n: i64) -> Expr {
    query(&n.to_string())
}

fn query(text: &str) -> Expr {
    Expr::Cast {
        arg: Box::new(Expr::lit(Datum::Text(text.into()))),
        to: SqlType::of(TypeKind::Tsquery),
    }
}

fn row(i: i64) -> Vec<Datum> {
    vec![Datum::Int8(i), Datum::Int8(i % 100)]
}

/// `select k from t where v in (words) [and k < to] order by k [limit limit]`.
#[derive(Clone)]
struct Ask {
    words: Vec<(i64, Expr)>,
    serves: bool,
    exact: bool,
    /// The other path: up to which key, and whether it is one with bounds.
    path: Option<(i64, bool)>,
    limit: Option<i64>,
}

fn asks(words: &[i64]) -> Ask {
    Ask {
        words: words.iter().map(|w| (*w, word(*w))).collect(),
        serves: true,
        exact: false,
        path: None,
        limit: None,
    }
}

/// The rows, and what was read for them.
fn run(ask: &Ask) -> Result<(Vec<i64>, Vec<String>)> {
    let t = table(vec![
        Field::new("k", SqlType::INT8, true),
        Field::new("v", SqlType::INT8, true),
    ]);
    let mut source = Words {
        source: MemSource::new(),
        serves: ask.serves,
        exact: ask.exact,
        read: Mutex::default(),
    };
    source
        .source
        .insert(&t, &(0..ROWS).map(row).collect::<Vec<_>>())?;
    let is = |(w, _): &(i64, Expr)| Expr::col(1).binary(BinaryOp::Eq, Expr::lit(Datum::Int8(*w)));
    let words = Expr::Or(ask.words.iter().map(is).collect());
    let less = |to| Expr::col(0).binary(BinaryOp::Lt, Expr::lit(Datum::Int8(to)));
    let path = ask.path.map(|(to, _)| PhysicalPlan::IndexScan {
        table: t.clone(),
        index: IndexRef {
            id: 1,
            name: "k".into(),
            columns: vec![0],
            unique: true,
        },
        lo: None,
        hi: Some(KeyBound {
            values: vec![Expr::lit(Datum::Int8(to))],
            inclusive: false,
        }),
        not_null: false,
        backward: false,
        ordered: false,
        projection: vec![0],
        filter: Some(words.clone()),
    });
    let all = [words].into_iter().chain(ask.path.map(|(to, _)| less(to)));
    let exact = PhysicalPlan::SeqScan {
        table: t.clone(),
        projection: vec![0],
        filter: ask.path.map(|(to, _)| less(to)),
    };
    let scan = PhysicalPlan::SeqScan {
        table: t,
        projection: vec![0],
        filter: Some(Expr::And(all.collect())),
    };
    let above = |input| {
        let sort = PhysicalPlan::Sort {
            input: Box::new(input),
            keys: vec![SortKey {
                expr: Expr::col(0),
                descending: false,
                nulls_first: false,
            }],
        };
        let limited = |limit| PhysicalPlan::Limit {
            input: Box::new(sort.clone()),
            limit: Some(Expr::lit(Datum::Int8(limit))),
            offset: None,
        };
        Box::new(ask.limit.map_or(sort.clone(), limited))
    };
    let any = ask.words.iter().zip(7..).map(|((_, word), id)| Match {
        index: WordsRef {
            id,
            name: "words".into(),
            column: 1,
            included: Vec::new(),
            config: None,
        },
        queries: vec![word.clone()],
        beside: Vec::new(),
    });
    let plan = PhysicalPlan::Matching {
        input: above(scan),
        path: path.map(above),
        exact: Some(above(exact)),
        bounded: ask.path.is_some_and(|(_, bounded)| bounded),
        any: any.collect(),
    };
    let budget = MemoryBudget::new(1 << 24);
    let cx = Context {
        env: Env::default(),
        source: &source,
        interrupt: None,
    };
    let mut op = build(&plan, &budget)?;
    let rows = collect(op.as_mut(), &cx);
    drop(op);
    assert_eq!(budget.used(), 0);
    let key = |r: &Vec<Datum>| match r[..] {
        [Datum::Int8(k)] => k,
        _ => panic!("{r:?}"),
    };
    let rows = rows?.iter().map(key).collect();
    Ok((rows, source.read.into_inner().unwrap()))
}

/// The keys below `to` whose rows have one of `words`.
fn right(words: &[i64], to: i64) -> Vec<i64> {
    (0..to).filter(|k| words.contains(&(k % 100))).collect()
}

const ASKED: &str = "[(7, 3)]";

#[test]
fn only_the_rows_found_are_read_and_the_conditions_are_theirs() {
    let (rows, read) = run(&asks(&[3])).unwrap();
    assert_eq!((rows, &read[..]), (right(&[3], ROWS), &[ASKED.into()][..]));
    let (rows, read) = run(&asks(&[3, 4])).unwrap();
    assert_eq!(rows, right(&[3, 4], ROWS));
    assert_eq!(read, ["[(7, 3), (8, 4)]"]);
    // More rows than a batch has.
    let words: Vec<_> = (0..90).collect();
    let (rows, read) = run(&asks(&words)).unwrap();
    assert_eq!((rows, read.len()), (right(&words, ROWS), 1));
}

/// The row too much is seen only by who looks at the words, which nobody does if there is said to be none.
#[test]
fn rows_that_are_found_exactly_are_not_looked_at() {
    let mut ask = asks(&[3]);
    ask.exact = true;
    let mut all = [right(&[3], ROWS), vec![77]].concat();
    all.sort_unstable();
    assert_eq!(run(&ask).unwrap(), (all.clone(), vec![ASKED.into()]));
    ask.path = Some((2_000, false));
    all.retain(|k| *k < 2_000);
    assert_eq!(run(&ask).unwrap(), (all, vec![ASKED.into()]));
    // By no index.
    ask.serves = false;
    let found = (right(&[3], 2_000), vec![ASKED.into(), "path".into()]);
    assert_eq!(run(&ask).unwrap(), found);
}

#[test]
fn an_index_that_does_not_serve_is_done_without() {
    let mut ask = asks(&[3]);
    ask.serves = false;
    let (rows, read) = run(&ask).unwrap();
    assert_eq!(
        (rows, read),
        (right(&[3], ROWS), vec![ASKED.into(), "all".into()])
    );
    ask.path = Some((4_000, false));
    let (rows, read) = run(&ask).unwrap();
    assert_eq!(
        (rows, read),
        (right(&[3], 4_000), vec![ASKED.into(), "path".into()])
    );
}

#[test]
fn null_finds_nothing_and_a_query_that_fails_is_left_to_the_rows() {
    let null = || (-1, Expr::null(SqlType::of(TypeKind::Tsquery)));
    let mut ask = asks(&[3]);
    ask.words.push(null());
    let (rows, read) = run(&ask).unwrap();
    assert_eq!((rows, read), (right(&[3], ROWS), vec![ASKED.into()]));
    ask.words = vec![null()];
    let (rows, read) = run(&ask).unwrap();
    assert_eq!((rows, read), (vec![], vec!["[]".into()]));
    ask.words = vec![(3, query("a b"))];
    let (rows, read) = run(&ask).unwrap();
    assert_eq!((rows, read), (right(&[3], ROWS), vec!["all".into()]));
}

/// What another index finds is read if it is little; else the words are looked up.
#[test]
fn a_few_rows_that_another_index_finds_are_read_instead() {
    let path = || "path".to_string();
    for (to, bounded, serves, read) in [
        (1_024, true, true, vec![path()]),
        (1_025, true, true, vec![path(), ASKED.into()]),
        (1_025, true, false, vec![path(), ASKED.into(), path()]),
        (0, true, true, vec![path()]),
        // Without bounds nobody knows.
        (1_024, false, true, vec![ASKED.into()]),
    ] {
        let mut ask = asks(&[3]);
        (ask.path, ask.serves) = (Some((to, bounded)), serves);
        let found = run(&ask).unwrap();
        assert_eq!(found, (right(&[3], to), read), "{to} {bounded} {serves}");
    }
}

/// A walk in the order that is wanted ends soon where many rows are found and few wanted.
#[test]
fn many_rows_found_are_not_sorted_for_the_first_few() {
    let many: Vec<_> = (0..50).collect();
    for (words, limit, walks) in [
        // 2,501 of 5,000 are found: 1,251 wanted ones are among about the first 2,501.
        (&many[..], 1_251, true),
        (&many[..], 1_252, false),
        // 1,001 are few enough to look at.
        (&many[..20], 1, false),
    ] {
        let mut ask = asks(words);
        (ask.path, ask.limit) = (Some((ROWS, false)), Some(limit));
        let (rows, read) = run(&ask).unwrap();
        assert_eq!(rows, right(words, ROWS)[..limit as usize]);
        assert_eq!(
            read.get(1).map(|r| &r[..]),
            walks.then_some("path"),
            "{limit}"
        );
    }
}
