//! Chains of `->` and `->>` against the same steps taken one by one.

use super::eval;
use crate::batch::{Batch, Column, Sel};
use crate::expr::{Expr, Func};
use crate::scalar::eval::{Env, eval_row};
use crate::testgen::Rng;
use crate::types::{Datum, SqlType, TypeKind};

const DOCS: [&str; 14] = [
    r#"{"a": {"b": {"c": 1}, "a": "x\ny"}, "b": [1, [2, {"a": "é"}], "s"]}"#,
    r#"{"a": [{"a": null}, {"a": true}, 3.50], "c": "plain"}"#,
    r#"{"a": 5, "b": "text", "c": null}"#,
    r#"[[["deep"]], {"a": {"a": {"a": {"a": 7}}}}]"#,
    r#"[1, "\u00e9", null, {"b": ""}]"#,
    r#"{"a": {}, "b": []}"#,
    r#" 5"#,
    r#""lone""#,
    r#"null"#,
    r#"{}"#,
    r#"[]"#,
    r#"{"a": "\ud83d", "b": {"a": 1}}"#,
    r#"{"a": {"a": "\ud83d"}, "b": {"a": 1}}"#,
    r#"{"b": {"b": {"b": [0, 1e3]}}}"#,
];

fn step(from: Expr, kind: TypeKind, key: Expr, text: bool) -> Expr {
    let place = key.ty(&[]).unwrap().kind;
    let name = match (kind, place, text) {
        (TypeKind::Json, TypeKind::Int4, false) => "json_array_element",
        (TypeKind::Json, TypeKind::Int4, true) => "json_array_element_text",
        (TypeKind::Json, _, false) => "json_object_field",
        (TypeKind::Json, _, true) => "json_object_field_text",
        (_, TypeKind::Int4, false) => "jsonb_array_element",
        (_, TypeKind::Int4, true) => "jsonb_array_element_text",
        (_, _, false) => "jsonb_object_field",
        (_, _, true) => "jsonb_object_field_text",
    };
    Expr::Func {
        func: Func::named(name, &[kind, place]).unwrap(),
        args: vec![from, key],
    }
}

#[test]
fn steps_at_once_lead_where_they_do_one_by_one() {
    let params = [Datum::Text("a".into()), Datum::Int4(1), Datum::Null];
    let env = Env {
        params: &params,
        ..Env::default()
    };
    let (mut some, mut errors) = (0, 0);
    for kind in [TypeKind::Json, TypeKind::Jsonb] {
        let mut docs = vec![Datum::Null];
        for d in DOCS {
            let text = Expr::lit(Datum::Text(d.into()));
            // A `jsonb` has no lone surrogates.
            docs.extend(eval_row(&text.cast(SqlType::of(kind)), &[], &env));
        }
        let whole = |rows: &[Datum]| {
            let c = Column::from_datums(SqlType::of(kind), rows).unwrap();
            Batch::new(vec![c], rows.len())
        };
        for seed in 0..1_500 {
            let mut rng = Rng::new(seed);
            let mut e = Expr::Column(0);
            let more = if rng.chance(8) { 9 } else { 2 };
            for left in (0..2 + rng.below(more)).rev() {
                let key = match rng.below(12) {
                    0 => Expr::Param {
                        index: 1,
                        ty: SqlType::TEXT,
                    },
                    1 => Expr::Param {
                        index: 2,
                        ty: SqlType::INT4,
                    },
                    2 if rng.chance(4) => Expr::Param {
                        index: 3,
                        ty: SqlType::TEXT,
                    },
                    2..=5 => Expr::lit(Datum::Int4(rng.below(5) as i32 - 2)),
                    n => Expr::lit(Datum::Text(
                        ["a", "b", "c", "a", "b", "a"][n as usize - 6].into(),
                    )),
                };
                e = step(e, kind, key, left == 0 && rng.chance(2));
            }
            let one = |d: &Datum| eval_row(&e, std::slice::from_ref(d), &env);
            let mut fine = Vec::new();
            for d in &docs {
                let alone = whole(std::slice::from_ref(d));
                let got = eval(&e, &alone, Sel::All(1), &env);
                match (one(d), got) {
                    (Ok(_), Ok(_)) => fine.push(d.clone()),
                    (Err(w), Err(g)) => {
                        assert_eq!(w.state, g.state, "{e:?} of {d:?}");
                        errors += 1;
                    }
                    (w, g) => panic!("{e:?} of {d:?}: {w:?} and {g:?}"),
                }
            }
            let batch = whole(&fine);
            let sel = Sel::All(fine.len());
            let got = eval(&e, &batch, sel, &env).unwrap();
            let got = got.into_column(fine.len(), sel, &env).unwrap();
            for (i, d) in fine.iter().enumerate() {
                let want = one(d).unwrap();
                some += usize::from(!want.is_null());
                assert_eq!(got.datum(i), want, "{e:?} of {d:?}");
            }
        }
    }
    assert!(some > 500 && errors > 10, "{some} {errors}");
}
