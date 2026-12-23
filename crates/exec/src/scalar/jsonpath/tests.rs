//! Limits of reading and printing; the rest is checked against Postgres in
//! `tests/jsonpath_oracle.rs`.

use super::{Id, MAX_DEPTH, Node, Op, Path};
use crate::arrays::ArrayOp;
use crate::error::SqlState;
use crate::expr::Expr;
use crate::func::kernel::Out;
use crate::memory::MemoryBudget;
use crate::scalar::eval::{Env, eval_row};
use crate::scalar::ops::{cast, parse, to_text};
use crate::testgen::call;
use crate::types::{Datum, SqlType, TypeKind};

/// As deep as may be, on a thread with the stack that a server's have.
#[test]
fn a_path_nested_too_deep_is_refused() {
    let run = || {
        let env = Env::default();
        let read = |text: String| parse(&text, SqlType::JSONPATH, &env);
        let deep = MAX_DEPTH as usize;
        for (open, inner, close) in [
            ("(", "$", ")"),
            ("-", "$", ""),
            ("-", "(1).b", ""),
            ("-", "(-1).b", ""),
            ("", "(1).b", "+1"),
            ("", "(-1).b", "+1"),
            ("$[", "$", "]"),
            ("$ ? (exists (", "$", "))"),
            ("!(", "1 == 1", ")"),
        ] {
            let text = |n: usize| format!("{}{inner}{}", open.repeat(n), close.repeat(n));
            // What is kept of the deepest that is read is read too.
            let (mut most, mut refused) = (0, deep + 1);
            while refused - most > 1 {
                let n = usize::midpoint(most, refused);
                match read(text(n)) {
                    Ok(_) => most = n,
                    Err(_) => refused = n,
                }
            }
            assert!(most >= deep / 3 - 1, "{open}: {most}");
            let v = read(text(most)).unwrap();
            Path::default().read(v.bytes().unwrap(), None).unwrap();
            let mut printed = String::new();
            to_text(&v, env.style, &mut printed);
            assert!(read(printed).is_ok(), "{open}{inner}{close}");
            let v = read(text(deep / 4)).unwrap();
            let mut printed = String::new();
            to_text(&v, env.style, &mut printed);
            assert!(!printed.is_empty());
            let e = read(text(deep + 1)).unwrap_err();
            assert_eq!(e.state, SqlState::StatementTooComplex, "{open}");
        }
        // Operators in a row nest as parentheses do, accessors do not.
        assert!(read(format!("1{}", "+1".repeat(deep - 1))).is_ok());
        assert!(read(format!("1{}", "+1".repeat(deep + 1))).is_err());
        assert!(read(format!("${}", ".a".repeat(10 * deep))).is_ok());
    };
    let thread = std::thread::Builder::new().stack_size(64 << 20);
    thread.spawn(run).unwrap().join().unwrap();
}

#[test]
fn the_memory_of_a_path_is_counted() {
    let text = format!("${}", ".a".repeat(10_000));
    let small = MemoryBudget::new(100_000);
    let e = Path::default()
        .read(text.as_bytes(), Some(&small))
        .unwrap_err();
    assert_eq!(e.state, SqlState::OutOfMemory);
    let large = MemoryBudget::new(10 << 20);
    let mut path = Path::default();
    path.read(text.as_bytes(), Some(&large)).unwrap();
    assert!(large.used() >= 10_000 * size_of::<super::Node>());
    drop(path);
    assert_eq!(large.used(), 0);
}

/// A part of a path and all in and behind it.
fn tree(path: &Path, first: Id) -> String {
    let mut shown = String::new();
    let mut at = Some(first);
    while let Some(id) = at {
        let Node { op, next } = path.node(id);
        let sub = |id| tree(path, id);
        let text = |s| String::from_utf8_lossy(path.bytes(s)).into_owned();
        shown += &match op {
            Op::And(a, b) => format!("(&& {} {})", sub(a), sub(b)),
            Op::Or(a, b) => format!("(|| {} {})", sub(a), sub(b)),
            Op::Compare(op, a, b) | Op::Arith(op, a, b) => {
                format!("({op:?} {} {})", sub(a), sub(b))
            }
            Op::StartsWith(a, b) => format!("(starts {} {})", sub(a), sub(b)),
            Op::LikeRegex(a, s, flags) => format!("(like {} {} {flags})", sub(a), text(s)),
            Op::Not(a) => format!("(! {})", sub(a)),
            Op::IsUnknown(a) => format!("(unknown {})", sub(a)),
            Op::Exists(a) => format!("(exists {})", sub(a)),
            Op::Plus(a) => format!("(+ {})", sub(a)),
            Op::Minus(a) => format!("(- {})", sub(a)),
            Op::Filter(a) => format!("(? {})", sub(a)),
            Op::Index(from, to) => {
                let each = path.ranges(from, to).iter();
                let each = each.map(|(a, b)| format!("{}:{}", sub(*a), b.map_or("".into(), sub)));
                format!("[{}]", each.collect::<Vec<_>>().join(","))
            }
            Op::String(s) | Op::Key(s) | Op::Variable(s) => text(s),
            Op::Number(tag, s) => format!("{tag:?}{:?}", path.bytes(s)),
            op => format!("{op:?}"),
        };
        shown.push('/');
        at = next;
    }
    shown
}

/// Every operation, with an accessor behind it and without, in every place.
#[test]
fn a_path_is_kept_as_it_was_meant() {
    let mut values: Vec<String> = Vec::new();
    for v in [
        "$", "1", "-1", "\"a\"", "$ + 1", "$ * 2", "-$", "+$.b", "-(1).b",
    ] {
        values.extend([format!("({v})"), format!("({v}).a"), v.into()]);
    }
    let predicates = [
        "$ == 1",
        "$ like_regex \"a\"",
        "$ starts with \"a\"",
        "!($ == 1)",
        "exists ($)",
        "($ == 1) is unknown",
        "$ == 1 && $ == 2",
        "$ == 1 || $ == 2",
    ];
    values.extend(predicates.map(|p| format!("({p}).type()")));
    let places = [
        "@",
        "(@).b",
        "@ + 1",
        "1 - @",
        "@ * 2",
        "2 / @",
        "-@",
        "(-@).c",
        "$[@]",
        "$[0 to @, 1]",
        "@ == 1",
        "1 < @",
        "@ starts with \"a\"",
        "@ like_regex \"a\" flag \"i\"",
        "exists (@)",
        "!(@ == 1)",
        "!(exists (@))",
        "(@ == 1) is unknown",
        "$ ? (@ > 1)",
        "$ ? (exists (@))",
        "@ == 1 && 2 == @",
        "@ == 1 || 2 == @",
        "(@ == 1 || 2 == 3) && 1 == 2",
        "(@ == 1).type()",
        "(1 == 1 && @ > 1).type()",
    ];
    let (mut given, mut printed) = (0, 0);
    for place in places {
        for v in &values {
            let text = place.replace('@', v);
            let mut out = Out::new(None);
            let (mut path, mut again) = (Path::default(), Path::default());
            path.accept(text.as_bytes(), &mut out)
                .unwrap_or_else(|e| panic!("{text}: {e:?}"));
            let kept = out.written().to_vec();
            match kept.strip_prefix(b" ") {
                Some(kept) => {
                    assert_eq!(kept, text.as_bytes());
                    given += 1;
                }
                None => printed += 1,
            }
            again.read(&kept, None).unwrap();
            assert_eq!(tree(&path, path.first), tree(&again, again.first), "{text}");
        }
    }
    assert!(given > 100 && printed > 500, "{given} {printed}");
}

/// The digits of `1e1000` are not in what is kept, nor is there a budget
/// for all of them.
#[test]
fn printing_takes_no_more_than_the_budget() {
    let long = format!("$[(1 + 2).abs(){}]", ",1e1000".repeat(2_000));
    let path = parse(&long, SqlType::JSONPATH, &Env::default()).unwrap();
    assert!(path.bytes().unwrap().len() <= long.len() + 1);
    let concat = |d: &Datum, env: &Env<'_>| {
        let of = Expr::lit(d.clone());
        eval_row(&call("concat", &[TypeKind::JsonPath], vec![of]), &[], env)
    };
    let array = Expr::Array {
        op: ArrayOp::Build { nested: false },
        args: vec![Expr::lit(path.clone())],
        ty: SqlType::of(TypeKind::JsonPath.array().unwrap()),
    };
    let array = eval_row(&array, &[], &Env::default()).unwrap();
    for (limit, fits) in [(3 << 19, false), (32 << 20, true)] {
        let budget = MemoryBudget::new(limit);
        let env = Env {
            budget: Some(&budget),
            ..Env::default()
        };
        let printed = [
            cast(&path, SqlType::TEXT, &env),
            cast(&array, SqlType::TEXT, &env),
            concat(&path, &env),
        ];
        for (i, r) in printed.into_iter().enumerate() {
            match r {
                Ok(d) => {
                    let len = d.bytes().map(<[u8]>::len);
                    assert!(fits && len > Some(2_000_000), "{i} in {limit}: {len:?}");
                }
                Err(e) => assert!(!fits && e.state == SqlState::OutOfMemory),
            }
        }
    }
}

/// A width is a number, which no long path is: not all of it is printed.
#[test]
fn a_path_as_a_width_is_not_printed_whole() {
    let long = format!("$[(1 + 2).abs(){}]", ",1e131071".repeat(100));
    let paths = [
        parse(&long, SqlType::JSONPATH, &Env::default()).unwrap(),
        parse(
            &format!("[{}1e131071]", "1e131071,".repeat(100)),
            SqlType::JSONB,
            &Env::default(),
        )
        .unwrap(),
    ];
    for path in paths {
        let kinds = [TypeKind::Text, path.kind().unwrap(), TypeKind::Text];
        let args = [Datum::Text("%*s".into()), path, Datum::Text("x".into())].map(Expr::lit);
        let e = eval_row(&call("format", &kinds, args.to_vec()), &[], &Env::default()).unwrap_err();
        assert_eq!(e.state, SqlState::InvalidTextRepresentation);
        assert!(e.message.len() < 2 << 20, "{}", e.message.len());
    }
}
