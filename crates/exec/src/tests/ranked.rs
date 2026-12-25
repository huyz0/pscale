//! Texts ranked by the words they have, with an index that has them and without.

use std::sync::Mutex;

use pscale_text::parser::Unwatched;
use pscale_text::ranking::{Asked, Counts, Found, Ranking, Weighing};

use super::ops::table;
use crate::error::Result;
use crate::expr::{BinaryOp, Expr, UnaryOp};
use crate::func::Func;
use crate::memory::MemoryBudget;
use crate::ops::{Context, KeyEnd, Near, RowCursor, TableSource, build, collect};
use crate::plan::{Beside, IndexRef, Measure, NearRef, PhysicalPlan, RankRef, SortKey, TableRef};
use crate::scalar::eval::{Env, eval_row};
use crate::scalar::search::Configuration;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType, TypeKind};

const TEXTS: [Option<&str>; 8] = [
    Some("the cat"),
    None,
    Some("a dog and a cat, a small cat"),
    Some("birds"),
    Some(""),
    Some("small dogs"),
    None,
    Some("a cat of the small ones"),
];

fn call(oid: u32, args: Vec<Expr>) -> Expr {
    Expr::Func {
        func: Func::by_oid(oid).unwrap(),
        args,
    }
}

fn text(t: &str) -> Expr {
    Expr::lit(Datum::Text(t.into()))
}

fn value(e: &Expr) -> Result<Datum> {
    eval_row(e, &[], &Env::default())
}

fn row(i: usize) -> Vec<Datum> {
    let text = TEXTS[i].map_or(Datum::Null, |t| Datum::Text(t.into()));
    vec![Datum::Int8(i as i64), text]
}

/// How many texts have each word, read one by one.
fn counted(asked: &Asked) -> Counts {
    let mut counts = Counts::new(asked.words().len());
    let mut found = Found::default();
    for text in TEXTS.iter().flatten() {
        let of = (Configuration::Simple, asked);
        let Ok(()) = found.read(of, text, Unwatched);
        counts.add(&found);
    }
    counts
}

/// An index that has the texts, if it serves.
struct Texts {
    source: MemSource,
    serves: bool,
    read: Mutex<Vec<String>>,
}

impl Texts {
    fn new(serves: bool) -> Self {
        let mut source = MemSource::new();
        let rows: Vec<_> = (0..TEXTS.len()).map(row).collect();
        source.insert(&texts(), &rows).unwrap();
        Texts {
            source,
            serves,
            read: Mutex::default(),
        }
    }

    fn say(&self, what: impl Into<String>) {
        self.read.lock().unwrap().push(what.into());
    }
}

impl TableSource for Texts {
    fn scan(&self, table: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        self.say("all");
        self.source.scan(table)
    }

    fn get(&self, table: &TableRef, key: &[Datum], row: &mut Vec<u8>) -> Result<bool> {
        self.source.get(table, key, row)
    }

    fn range(
        &self,
        _: &TableRef,
        _: &IndexRef,
        _: Option<KeyEnd<'_>>,
        _: Option<KeyEnd<'_>>,
    ) -> Result<Box<dyn RowCursor + Send>> {
        unreachable!("no other index")
    }

    fn nearest(
        &self,
        table: &TableRef,
        index: &NearRef,
        (query, beside): (&Datum, &[Beside<Vec<Datum>>]),
        rows: usize,
    ) -> Result<Option<Near>> {
        assert_eq!((index.id, index.measure), (7, Measure::Bm25));
        assert!(beside.is_empty());
        self.say(format!("best {rows}"));
        let by = Ranking::of_bytes(query.bytes().unwrap()).unwrap();
        let mut best: Vec<_> = (0..TEXTS.len())
            .filter_map(|i| {
                let mut found = Found::default();
                let of = (by.configuration, &by.asked);
                let Ok(()) = found.read(of, TEXTS[i]?, Unwatched);
                Some((by.score(&found, Unwatched).unwrap(), i)).filter(|(score, _)| *score < 0.0)
            })
            .collect();
        best.sort_by(|a, b| a.0.total_cmp(&b.0));
        let all = best.len() < rows;
        best.truncate(rows);
        let mut near = MemSource::new();
        near.insert(table, &best.iter().map(|b| row(b.1)).collect::<Vec<_>>())?;
        let rows = near.scan(table)?;
        Ok(self.serves.then_some(Near { rows, all }))
    }

    fn counts(
        &self,
        _: &TableRef,
        index: &NearRef,
        (by, asked): (Configuration, &Asked),
    ) -> Result<Option<Counts>> {
        assert_eq!((index.id, by), (7, Configuration::Simple));
        self.say("counts");
        Ok(self.serves.then(|| counted(asked)))
    }
}

fn texts() -> TableRef {
    table(vec![
        Field::new("k", SqlType::INT8, true),
        Field::new("t", SqlType::TEXT, true),
    ])
}

fn run(plan: &PhysicalPlan, source: &Texts) -> Result<Vec<Vec<Datum>>> {
    let budget = MemoryBudget::new(1 << 24);
    let cx = Context {
        env: Env::default(),
        source,
        interrupt: None,
    };
    let mut op = build(plan, &budget)?;
    let rows = collect(op.as_mut(), &cx);
    drop(op);
    assert_eq!(budget.used(), 0);
    rows
}

fn near() -> NearRef {
    NearRef {
        id: 7,
        name: "i".into(),
        column: 1,
        included: Vec::new(),
        measure: Measure::Bm25,
    }
}

fn ranking(index: bool, query: Expr) -> PhysicalPlan {
    PhysicalPlan::Ranking {
        input: Box::new(PhysicalPlan::SeqScan {
            table: texts(),
            projection: vec![1],
            filter: None,
        }),
        by: RankRef {
            index: index.then(near),
            config: Some(3748),
            weighing: Weighing::default(),
        },
        query,
    }
}

fn read(source: &Texts) -> Vec<String> {
    std::mem::take(&mut source.read.lock().unwrap())
}

#[test]
fn an_index_counts_the_texts_or_they_are_read() {
    let mut all = Vec::new();
    for (index, serves, by) in [
        (true, true, vec!["counts"]),
        (true, false, vec!["counts", "all"]),
        (false, true, vec!["all"]),
    ] {
        let source = Texts::new(serves);
        let rows = run(&ranking(index, text("small \"a cat\" big")), &source).unwrap();
        assert_eq!(read(&source), by);
        let [Datum::Bytea(b)] = &rows.concat()[..] else {
            panic!("{rows:?}")
        };
        all.push(Ranking::of_bytes(b).unwrap());
    }
    // The empty text and the nulls do not count.
    assert_eq!((all[0].counts.texts, all[0].counts.lexemes), (5, 19));
    // a, big, cat, small.
    assert_eq!(all[0].counts.with, [2, 0, 3, 3]);
    assert!(all.iter().all(|r| *r == all[0]));
    // No words are asked for: nothing is read.
    let source = Texts::new(true);
    let rows = run(&ranking(true, Expr::null(SqlType::TEXT)), &source).unwrap();
    assert_eq!((rows, read(&source)), (vec![vec![Datum::Null]], vec![]));
}

/// `select k, t <@> words from t where t <@> words < below order by 2 limit limit`.
fn best(words: &str, limit: i64, below: Option<f64>) -> (Vec<(i64, Option<f64>)>, Vec<String>) {
    let source = Texts::new(true);
    let by = run(&ranking(true, text(words)), &source).unwrap().concat();
    read(&source);
    let by = Expr::lit(by[0].clone());
    let score = |column| {
        call(
            9086,
            vec![Expr::col(column), by.clone(), Expr::lit(Datum::Int8(7))],
        )
    };
    let below = below.map(|b| Expr::lit(Datum::Float8(b)));
    let less = below.clone().map(|b| score(1).binary(BinaryOp::Lt, b));
    let input = PhysicalPlan::SeqScan {
        table: texts(),
        projection: vec![0, 1],
        filter: less,
    };
    let zero = score(1).binary(BinaryOp::Eq, Expr::lit(Datum::Float8(0.0)));
    let filter = |predicate| PhysicalPlan::Filter {
        input: Box::new(input.clone()),
        predicate,
    };
    let null = Expr::Unary {
        op: UnaryOp::IsNull,
        arg: Box::new(score(1)),
    };
    let rest = PhysicalPlan::Append {
        inputs: vec![filter(zero), filter(null)],
        schema: input.schema().unwrap(),
    };
    let plan = PhysicalPlan::Limit {
        input: Box::new(PhysicalPlan::Nearest {
            input: Box::new(PhysicalPlan::Sort {
                input: Box::new(input.clone()),
                keys: vec![SortKey {
                    expr: score(1),
                    descending: false,
                    nulls_first: false,
                }],
            }),
            path: None,
            index: near(),
            query: by.clone(),
            beside: Vec::new(),
            rest: Some(Box::new(rest)),
            below,
        }),
        limit: Some(Expr::lit(Datum::Int8(limit))),
        offset: None,
    };
    let rows = run(&plan, &source).unwrap();
    let rows = rows.iter().map(|r| {
        let Datum::Int8(k) = r[0] else { panic!() };
        let score = eval_row(&score(1), r, &Env::default()).unwrap();
        let score = match score {
            Datum::Float8(s) => Some(s),
            _ => None,
        };
        (k, score)
    });
    (rows.collect(), read(&source))
}

fn keys(found: &[(i64, Option<f64>)]) -> Vec<i64> {
    found.iter().map(|f| f.0).collect()
}

#[test]
fn rows_with_nothing_asked_for_come_after_those_the_index_has() {
    let (rows, read) = best("cat small", 2, None);
    assert_eq!((keys(&rows), read), (vec![2, 7], vec!["best 2".to_owned()]));
    // The last two are as good, so they come as in the table.
    let (rows, read) = best("cat small", 4, None);
    assert_eq!(
        (keys(&rows), read),
        (vec![2, 7, 0, 5], vec!["best 4".to_owned()])
    );
    let scores: Vec<f64> = rows.iter().map(|r| r.1.unwrap()).collect();
    assert!(scores.is_sorted() && scores[3] < 0.0, "{scores:?}");
    // Now those without either word, in the table's order, and the nulls only once these are given.
    let (rows, read) = best("cat small", 6, None);
    assert_eq!(keys(&rows), [2, 7, 0, 5, 3, 4]);
    assert_eq!((rows[4].1, rows[5].1), (Some(0.0), Some(0.0)));
    assert_eq!(read, ["best 6", "all"]);
    let (rows, read) = best("cat small", 9, None);
    assert_eq!(keys(&rows), [2, 7, 0, 5, 3, 4, 1, 6]);
    assert_eq!(rows[7].1, None);
    assert_eq!(read, ["best 9", "all", "all"]);
    // Nothing that is known.
    let (rows, _) = best("fish", 3, None);
    assert_eq!(keys(&rows), [0, 2, 3]);
}

#[test]
fn a_condition_that_wants_a_score_leaves_the_others_unread() {
    let (rows, read) = best("cat", 5, Some(0.0));
    assert_eq!(
        (keys(&rows), read),
        (vec![0, 2, 7], vec!["best 5".to_owned()])
    );
    let (rows, read) = best("cat", 5, Some(0.5));
    assert_eq!((keys(&rows), read.len()), (vec![0, 2, 7, 3, 4], 2));
}

#[test]
fn a_query_names_its_index() {
    let kind = SqlType::of(TypeKind::Bm25Query);
    let cast = |t: &str| Expr::Cast {
        arg: Box::new(text(t)),
        to: kind,
    };
    let made = |words, index| call(9081, vec![text(words), text(index)]);
    let words = |q: Expr, by| value(&call(9085, vec![q, text(by)]));
    assert_eq!(
        value(&made("a:b", "i")).unwrap(),
        Datum::Text("i:a:b".into())
    );
    assert_eq!(
        value(&call(9080, vec![text("a:b")])).unwrap(),
        Datum::Text(":a:b".into())
    );
    assert_eq!(
        words(made("a:b", "i"), "i").unwrap(),
        Datum::Text("a:b".into())
    );
    assert_eq!(
        words(cast("i:cat"), "i").unwrap(),
        Datum::Text("cat".into())
    );
    assert_eq!(words(cast("cat"), "i").unwrap(), Datum::Text("cat".into()));
    for wrong in [
        words(made("a", "i"), ""),
        value(&made("a", "")),
        value(&made("a", "b:c")),
    ] {
        assert_eq!(wrong.unwrap_err().state.code(), "22023");
    }
    let same = call(9082, vec![cast(":cat"), call(9080, vec![text("cat")])]);
    assert_eq!(value(&same).unwrap(), Datum::Bool(true));
}

#[test]
fn a_damaged_ranking_is_refused() {
    let by = Expr::lit(Datum::Bytea([1, 2, 3].as_slice().into()));
    assert_eq!(
        value(&call(9086, vec![text("a"), by, Expr::lit(Datum::Int8(0))]))
            .unwrap_err()
            .state
            .code(),
        "XX001"
    );
}
