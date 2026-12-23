//! Limits of evaluation; the rest is checked against Postgres in
//! `tests/jsonpath_run_oracle.rs`.

use std::sync::Arc;

use super::{Kept, query};
use crate::error::{Result, SqlState};
use crate::expr::{Expr, Func};
use crate::interrupt::{Interrupt, Reason};
use crate::memory::MemoryBudget;
use crate::scalar::eval::{Env, Patterns, eval_row};
use crate::scalar::jsonpath::Path;
use crate::scalar::jsonpath::run::Call;
use crate::scalar::ops::parse;
use crate::types::{Datum, SqlType};

fn read(text: &str, ty: SqlType) -> Datum {
    parse(text, ty, &Env::default()).unwrap_or_else(|e| panic!("{text:.40}: {e:?}"))
}

/// `jsonb_path_query_array(doc, path)`, or another of the functions.
fn ask(oid: u32, doc: &Datum, path: &str, silent: bool, env: &Env<'_>) -> Result<Datum> {
    let args = [
        doc.clone(),
        read(path, SqlType::JSONPATH),
        read("{}", SqlType::JSONB),
        Datum::Bool(silent),
    ];
    let func = Func::by_oid(oid).unwrap();
    let args = args.map(Expr::lit).to_vec();
    eval_row(&Expr::Func { func, args }, &[], env)
}

/// On a thread with the stack that a server's have.
#[test]
fn deep_documents_and_paths_fit_in_the_stack() {
    let run = || {
        let env = Env::default();
        let nested = |n: usize| {
            read(
                &format!("{}1{}", "[".repeat(n), "]".repeat(n)),
                SqlType::JSONB,
            )
        };
        let deep = nested(7_999);
        let leaf = ask(4007, &deep, "$.**{last}", false, &env).unwrap();
        assert_eq!(leaf, read("[1]", SqlType::JSONB));
        assert_eq!(
            ask(4005, &deep, "$.** ? (@ == 2)", false, &env),
            Ok(Datum::Bool(false))
        );
        // Each filter goes down all of the document again.
        let within = |n: usize| {
            let (open, close) = ("$.**{last} ? (exists (", "))");
            format!(
                "{}$.**{{last}} ? (@ > 1){}",
                open.repeat(n),
                close.repeat(n)
            )
        };
        let doc = nested(3_900);
        let e = ask(4005, &doc, &within(4), true, &env).unwrap_err();
        assert_eq!(e.state, SqlState::StatementTooComplex);
        assert_eq!(
            ask(4005, &doc, &within(2), true, &env),
            Ok(Datum::Bool(false))
        );
        // A path as deep as may be.
        for (open, inner, close) in [
            ("$ ? (exists (", "$", "))"),
            ("$[", "0", "]"),
            ("!(", "$ == 1", ")"),
            ("-(", "$", ")"),
            ("(1 + ", "1", ")"),
        ] {
            let n = 990;
            let path = format!("{}{inner}{}", open.repeat(n), close.repeat(n));
            ask(4007, &nested(0), &path, true, &env).unwrap();
        }
    };
    let thread = std::thread::Builder::new().stack_size(64 << 20);
    thread.spawn(run).unwrap().join().unwrap();
}

#[test]
fn the_memory_of_values_is_counted() {
    let budget = MemoryBudget::new(2 << 20);
    let env = Env {
        budget: Some(&budget),
        ..Env::default()
    };
    let list = |n: usize, of: &str| {
        read(
            &format!("[{}{of}]", format!("{of},").repeat(n - 1)),
            SqlType::JSONB,
        )
    };
    let (few, many) = (list(5_000, "1"), list(300_000, "1"));
    for path in [
        "$[*] + 1",
        "$[*].string()",
        "strict $ ? (@[*] == 2)",
        "-$",
        "$[*]",
    ] {
        let e = ask(4007, &many, path, true, &env).expect_err(path);
        assert_eq!(e.state, SqlState::OutOfMemory, "{path}");
        ask(4007, &few, path, true, &env).unwrap();
        assert_eq!(budget.used(), 0);
    }
    // What a predicate that fails has read is given back, each time.
    let pairs = list(100_000, "[1,\"a\"]");
    let none = ask(
        4005,
        &pairs,
        "strict $[*] ? (-@[*] == 1 || @[*].abs() == 1)",
        true,
        &env,
    );
    assert_eq!(none, Ok(Datum::Bool(false)));
    let none = ask(4005, &pairs, "$[*] ? (@ == \"b\")", true, &env);
    assert_eq!(none, Ok(Datum::Bool(false)));
}

/// The buffers of one call are the next one's.
#[test]
fn calls_share_their_buffers() {
    let doc = read("[1, 2, 3, 4]", SqlType::JSONB);
    let mut path = Path::default();
    path.read(b"$[*]", None).unwrap();
    let call = Call {
        doc: doc.bytes().unwrap(),
        path: &path,
        vars: None,
        silent: false,
    };
    let mut kept = Kept::new(None);
    let mut at = || {
        query(call, &Env::default(), &mut kept, |v| {
            assert_eq!(v.len(), 4);
            Ok(v.as_ptr().addr())
        })
        .unwrap()
    };
    assert_eq!(at(), at());
}

#[test]
fn a_long_search_can_be_stopped() {
    let doc = read(&format!("[{}1]", "1,".repeat(2_000)), SqlType::JSONB);
    let path = "$[*] ? (@ > $[*])";
    let interrupt = Arc::new(Interrupt::new());
    let patterns = Patterns::new(Some(Arc::clone(&interrupt)));
    let env = Env {
        patterns: Some(&patterns),
        ..Env::default()
    };
    interrupt.set(Reason::Cancel);
    let e = ask(4005, &doc, path, true, &env).unwrap_err();
    assert_eq!(e.state, SqlState::QueryCanceled);
    // While a query is planned it is left for later.
    let patterns = Patterns::brief();
    let env = Env {
        patterns: Some(&patterns),
        ..Env::default()
    };
    let e = ask(4005, &doc, path, true, &env).unwrap_err();
    assert_eq!(e.state, SqlState::OutOfMemory);
    // What takes a moment is not.
    assert_eq!(ask(4005, &doc, "$[5]", true, &env), Ok(Datum::Bool(true)));
}

/// Objects have ids of their own, also one behind an empty key.
#[test]
fn objects_are_told_apart() {
    let doc = read(r#"{"": {"": {}, "x": 1}, "y": {"z": 2}}"#, SqlType::JSONB);
    let path = r#"strict $.** ? (@.type() == "object").keyvalue().id"#;
    let ids = ask(4007, &doc, path, false, &Env::default()).unwrap();
    let ids = crate::types::jsonb::JsonbRef::of(ids.bytes().unwrap());
    let mut ids: Vec<_> = (ids.values())
        .map(|v| v.number().unwrap().trunc().unwrap())
        .collect();
    assert_eq!((ids.len(), ids[0]), (5, 0));
    assert!(ids.iter().all(|id| *id >= 0));
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 3);
}
