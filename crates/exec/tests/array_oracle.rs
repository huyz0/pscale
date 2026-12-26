//! Arrays against recorded answers of Postgres 17: reading and printing
//! them, casts, comparisons, `ARRAY[..]`, subscripts and slices, `ANY` and
//! `ALL`, and every function, over elements of every kind (AC-206).

mod common;
#[path = "common/elements.rs"]
mod elements;

use common::recorded;
use elements::elements;
use pscale_exec::arrays::{ArrayFunc, ArrayOp, Bounds, Test};
use pscale_exec::expr::{BinaryOp, Expr};
use pscale_exec::scalar::Style;
use pscale_exec::testgen::Rng;
use pscale_exec::types::{Datum, SqlType, TypeKind};

/// The type a kind's elements have here.
fn typed(kind: TypeKind) -> SqlType {
    match kind {
        TypeKind::Bpchar => SqlType::bpchar(4),
        _ => SqlType::of(kind),
    }
}

fn array_of(ty: SqlType) -> SqlType {
    SqlType {
        kind: ty.kind.array().expect("it has arrays"),
        ..ty
    }
}

/// The text `v` read as a value of a type.
fn read(v: &str, ty: SqlType) -> Expr {
    Expr::lit(Datum::Text(v.into())).cast(ty)
}

fn number(v: i32) -> Expr {
    Expr::lit(Datum::Int4(v))
}

/// Arrays as text: `0` to `4` stand for elements, `n` for a null.
const SHAPES: [&str; 14] = [
    "{}",
    "{0}",
    "{n}",
    "{0,1,2}",
    "{3,n,0,0,4}",
    "[0:1]={1,2}",
    "[-2:0]={0,n,1}",
    "{{0,1},{2,3}}",
    "{{0,n}}",
    "{{0},{1}}",
    "[2:3][-1:0]={{0,1},{2,4}}",
    "{{{0,1},{1,2}},{{2,3},{n,0}}}",
    "{4,3,2,1,0,0,1,2,3,4,n,1,2}",
    "{2,2}",
];

fn shape(s: &str, kind: TypeKind) -> String {
    let e = elements(kind);
    let mut out = String::new();
    // The bounds stay as they are.
    let (bounds, items) = s.split_at(s.find('=').map_or(0, |i| i + 1));
    out.push_str(bounds);
    for c in items.chars() {
        match c {
            'n' => out.push_str("NULL"),
            '0'..='4' => out.push_str(&format!("\"{}\"", e[c as usize - '0' as usize])),
            c => out.push(c),
        }
    }
    out
}

/// An array of elements of this kind, seldom a null one.
fn array(rng: &mut Rng, kind: TypeKind) -> Expr {
    let ty = array_of(typed(kind));
    match rng.chance(12) {
        true => Expr::null(ty),
        false => read(&shape(rng.pick(&SHAPES), kind), ty),
    }
}

fn element(rng: &mut Rng, kind: TypeKind) -> Expr {
    match rng.chance(6) {
        true => Expr::null(typed(kind)),
        false => read(rng.pick(&elements(kind)), typed(kind)),
    }
}

fn kinds() -> impl Iterator<Item = TypeKind> {
    let kinds = TypeKind::ALL.into_iter();
    // `vector_oracle` has those of vectors, `search_oracle` those of searches, the corpus of
    // `pscale-sql` those of records, and `regs.txt` of pscale-gateway those of objects.
    let elsewhere = |k: TypeKind| {
        k.is_oid() && k != TypeKind::Oid
            || k.vector_element().is_some()
            || matches!(
                k,
                TypeKind::Vector
                    | TypeKind::AclItem
                    | TypeKind::Tsvector
                    | TypeKind::Tsquery
                    | TypeKind::Record
            )
    };
    kinds.filter(move |k| k.array().is_some() && k.is_comparable() && !elsewhere(*k))
}

/// What draws the cases of a kind: those that came later have their own, so
/// that the cases of the others stay what they were.
fn drawn<'a>(k: TypeKind, rng: &'a mut Rng, own: &'a mut Rng) -> &'a mut Rng {
    use TypeKind::{Bit, Char, Cidr, Inet, Jsonb, Macaddr, Macaddr8, Money, Name, Varbit};
    match k {
        Jsonb | Inet | Cidr | Macaddr | Macaddr8 | Bit | Varbit | Money | Name | Char => own,
        _ => rng,
    }
}

fn call(op: ArrayOp, args: Vec<Expr>, ty: SqlType) -> Expr {
    Expr::Array { op, args, ty }
}

#[test]
fn text_forms_match_recorded_postgres() {
    let texts = [
        "{}",
        " { } ",
        "{1,2,3}",
        "{ 1 , 2 }",
        "{1,,2}",
        "{1,2,}",
        "{,1}",
        "{1 2}",
        "{1}x",
        "1",
        "",
        "{",
        "}",
        "{1",
        "{1}}",
        "{{1},{2}}",
        "{{1},2}",
        "{1,{2}}",
        "{{1,2},{3}}",
        "{{},{}}",
        "{{}}",
        "{{1},{}}",
        "{null,NULL,\"NULL\",nUll}",
        "[1:2]={1,2}",
        "[0:1]={1,2}",
        "[2]={1,2}",
        "[2:1]={}",
        "[1:2]={1}",
        "[1:2]{1,2}",
        "[1:2] = {1,2}",
        "[1:2][1:1]={{1},{2}}",
        "[1:2]={{1},{2}}",
        "[1:]={1}",
        "[:1]={1}",
        "[a:b]={1}",
        "[1:2147483647]={1}",
        "[1:99999999999]={1}",
        "[-1:0]={1,2}",
        "[+1:2]={1,2}",
        "[2147483647:2147483647]={1}",
        "[1:1][1:1][1:1][1:1][1:1][1:1][1:1]={{{{{{{1}}}}}}}",
        "{{{{{{{1}}}}}}}",
        "{{{{{{1}}}}}}",
        "{\"1\"}",
        "{\"1\"2}",
        "{1\"2\"}",
        "{\"1}",
        "{\\1}",
        "{1\\",
        "{\"1\\",
        "\u{b}{1}\t\n",
        "x{1}",
        "[1:2]",
        "[",
        "[1",
        "[1:2]=",
        "[1 : 2]={1,2}",
        "{1;2}",
        "{'1'}",
        "{nul}",
        "{ null }",
    ];
    let strings = [
        "{a,b}",
        "{ a b , c}",
        "{\"a,b\",\"{c}\"}",
        "{\"\"}",
        "{\"a\\\"b\\\\\"}",
        "{a\\,b}",
        "{a\\ }",
        "{\\ a}",
        "{\"a\" }",
        "{\"null\"}",
        "{NULL}",
        "{\\NULL}",
        "{é, ü}",
        "{\" \"}",
        "{a'b}",
        "{\"a\nb\"}",
        "{\"\\x\"}",
        "{a\"b\"}",
        "{[1:2]}",
        "{a=b}",
        "{\u{a0}}",
    ];
    let mut out: Vec<Expr> = Vec::new();
    let of = |k: TypeKind| array_of(SqlType::of(k));
    texts
        .iter()
        .for_each(|t| out.push(read(t, of(TypeKind::Int4))));
    texts
        .iter()
        .for_each(|t| out.push(read(t, of(TypeKind::Text))));
    strings
        .iter()
        .for_each(|t| out.push(read(t, of(TypeKind::Text))));
    strings
        .iter()
        .for_each(|t| out.push(read(t, array_of(SqlType::bpchar(2)))));
    for k in kinds() {
        SHAPES
            .iter()
            .for_each(|s| out.push(read(&shape(s, k), array_of(typed(k)))));
        out.push(read("{x}", of(k)));
        out.push(read("{\"\"}", of(k)));
    }
    let to = [
        of(TypeKind::Text),
        of(TypeKind::Int8),
        of(TypeKind::Int2),
        of(TypeKind::Bool),
        of(TypeKind::Float8),
        of(TypeKind::Date),
        array_of(SqlType::bpchar(1)),
        array_of(SqlType::varchar(1)),
        array_of(SqlType::numeric(3, 1)),
        of(TypeKind::Numeric),
        of(TypeKind::Timestamp),
    ];
    for k in kinds() {
        for t in to {
            let e = read(&shape("{{0,n},{1,2}}", k), array_of(typed(k)));
            let e = e.cast(t);
            // Postgres's `"char"` of no character is a `char(1)` of a zero byte, which prints as none.
            if k == TypeKind::Char && t == array_of(SqlType::bpchar(1)) {
                continue;
            }
            if e.ty(&[]).is_ok() && pscale_exec::expr::can_cast(k, t.kind.element().expect("array"))
            {
                out.push(e);
            }
        }
    }
    recorded::check("arrays_text", &out);
}

const COMPARISONS: [BinaryOp; 6] = [
    BinaryOp::Eq,
    BinaryOp::Ne,
    BinaryOp::Lt,
    BinaryOp::Le,
    BinaryOp::Gt,
    BinaryOp::Ge,
];

#[test]
fn comparisons_match_recorded_postgres() {
    let mut rng = Rng::new(2);
    let (rng, own) = (&mut rng, &mut Rng::new(107));
    let mut out: Vec<Expr> = Vec::new();
    for k in kinds() {
        let rng = drawn(k, rng, own);
        for _ in 0..30 {
            let ops = [
                &COMPARISONS[..],
                &[BinaryOp::IsDistinctFrom, BinaryOp::IsNotDistinctFrom],
            ];
            let op = rng.pick(&ops.concat());
            out.push(array(rng, k).binary(op, array(rng, k)));
        }
        for _ in 0..60 {
            let (op, all) = (rng.pick(&COMPARISONS), rng.chance(2));
            let test = Test::Op(op);
            let args = vec![element(rng, k), array(rng, k)];
            out.push(call(ArrayOp::Any { test, all }, args, SqlType::BOOL));
        }
    }
    for _ in 0..60 {
        let ops = [
            BinaryOp::Like,
            BinaryOp::NotLike,
            BinaryOp::ILike,
            BinaryOp::NotILike,
        ];
        let (test, all) = (Test::Op(rng.pick(&ops)), rng.chance(2));
        let args = vec![element(rng, TypeKind::Text), array(rng, TypeKind::Text)];
        out.push(call(ArrayOp::Any { test, all }, args, SqlType::BOOL));
    }
    recorded::check("arrays_compare", &out);
}

#[test]
fn constructors_and_subscripts_match_recorded_postgres() {
    let mut rng = Rng::new(3);
    let (rng, own) = (&mut rng, &mut Rng::new(107));
    let mut out: Vec<Expr> = Vec::new();
    for k in kinds() {
        let rng = drawn(k, rng, own);
        let ty = array_of(typed(k));
        for n in 0..8 {
            let args = (0..n).map(|_| element(rng, k)).collect();
            out.push(call(ArrayOp::Build { nested: false }, args, ty));
            let one = array(rng, k);
            let args = (0..n % 4)
                .map(|_| match rng.chance(4) {
                    true => array(rng, k),
                    false => one.clone(),
                })
                .collect();
            out.push(call(ArrayOp::Build { nested: true }, args, ty));
        }
        for _ in 0..30 {
            let mut at = |least: i32| match rng.chance(15) {
                true => Expr::null(SqlType::INT4),
                false => number(rng.below(6) as i32 - least),
            };
            let subscripts: Vec<Expr> = (0..3).map(|_| at(2)).collect();
            let n = 1 + rng.below(3) as usize;
            let mut args = vec![array(rng, k)];
            args.extend_from_slice(&subscripts[..n]);
            out.push(call(ArrayOp::Element, args, typed(k)));
            let mut args = vec![array(rng, k)];
            let mut bounds = Vec::new();
            for s in &subscripts[..n] {
                let b = Bounds {
                    lower: rng.chance(2),
                    upper: rng.chance(2),
                };
                if b.lower {
                    args.push(number(rng.below(4) as i32 - 2));
                }
                if b.upper {
                    args.push(s.clone());
                }
                bounds.push(b);
            }
            out.push(call(ArrayOp::Slice(bounds.into()), args, ty));
        }
    }
    recorded::check("arrays_parts", &out);
}

/// What assigns to an element and to a slice of a column that holds `a`.
const ASSIGN: &str = "\
CREATE FUNCTION pg_temp.set_element(a anyarray, v anyelement, at text) RETURNS anyarray \
LANGUAGE plpgsql AS $f$ BEGIN \
EXECUTE 'CREATE TEMP TABLE one ON COMMIT DROP AS SELECT $1 AS a' USING a; \
EXECUTE 'UPDATE one SET a' || at || ' = $1 RETURNING a' INTO a USING v; RETURN a; END $f$; \
CREATE FUNCTION pg_temp.set_slice(a anyarray, v anyarray, at text) RETURNS anyarray \
LANGUAGE plpgsql AS $f$ BEGIN \
EXECUTE 'CREATE TEMP TABLE one ON COMMIT DROP AS SELECT $1 AS a' USING a; \
EXECUTE 'UPDATE one SET a' || at || ' = $1 RETURNING a' INTO a USING v; RETURN a; END $f$;";

#[test]
fn assignments_match_recorded_postgres() {
    let mut rng = Rng::new(5);
    let (rng, own) = (&mut rng, &mut Rng::new(107));
    let mut cases: Vec<Expr> = Vec::new();
    let far = [i32::MIN, i32::MIN + 1, i32::MAX - 1, i32::MAX];
    for k in kinds() {
        let rng = drawn(k, rng, own);
        let ty = array_of(typed(k));
        for i in 0..60 {
            let mut at = || match rng.below(40) {
                0 => Expr::null(SqlType::INT4),
                1 => number(rng.pick(&far)),
                _ => number(rng.below(8) as i32 - 3),
            };
            let given: Vec<Expr> = (0..6).map(|_| at()).collect();
            let n = 1 + (rng.below(5) / 2) as usize;
            let mut args = vec![array(rng, k)];
            if i % 2 == 0 {
                args.extend_from_slice(&given[..n]);
                args.push(element(rng, k));
                cases.push(call(ArrayOp::Set(None), args, ty));
                continue;
            }
            let mut bounds = Vec::new();
            for g in given.chunks(2).take(n) {
                let b = Bounds {
                    lower: !rng.chance(4),
                    upper: !rng.chance(4),
                };
                args.extend(b.lower.then(|| g[0].clone()));
                args.extend(b.upper.then(|| g[1].clone()));
                bounds.push(b);
            }
            args.push(array(rng, k));
            cases.push(call(ArrayOp::Set(Some(bounds.into())), args, ty));
        }
    }
    let session = recorded::Session {
        set: ASSIGN.into(),
        style: Style::default(),
        cases,
    };
    recorded::check_in("arrays_assign", &[session]);
}

#[test]
fn functions_match_recorded_postgres() {
    let mut rng = Rng::new(4);
    let (rng, own) = (&mut rng, &mut Rng::new(107));
    let mut out: Vec<Expr> = Vec::new();
    let ints = array_of(SqlType::INT4);
    let texts = ",//b/ /é/NULL/a,b,,NULL,b/é,ü/,,/xbyb/%s,%2$L|/%s;%3$I %-6s|/%*s|%%".split('/');
    let texts: Vec<&str> = texts.collect();
    // The oracles of `json` have those of documents, `regex_oracle` those of patterns and
    // `names_oracle` the other.
    let elsewhere = |n: &str| {
        n.contains("json") || n.starts_with("regexp_") || n == "parse_ident"
        // It asks of tables: `partitions.txt` of the gateway.
        || n == "satisfies_hash_partition"
    };
    let here = |f: &ArrayFunc| !f.is_volatile() && !elsewhere(f.name());
    for f in ArrayFunc::all().filter(here) {
        let general = f.args(TypeKind::Int4) != f.args(TypeKind::Text);
        let calls = if general { 12 } else { 80 };
        for k in kinds().filter(|k| general || *k == TypeKind::Date) {
            let rng = drawn(k, rng, own);
            // The lengths and the sizes of an array to fill are integers' own.
            let fills = f.name() == "array_fill";
            for _ in 0..calls {
                let args = f.args(k).expect("every kind has arrays");
                let mut i = 0;
                let args: Vec<Expr> = args
                    .into_iter()
                    .map(|a| {
                        i += 1;
                        match a {
                            _ if fills && i > 1 => {
                                let shapes = [
                                    "{2}", "{2,3}", "{}", "{0}", "{1,2,1}", "{{1,2}}", "{2,NULL}",
                                    "{-1}",
                                ];
                                match rng.chance(10) {
                                    true => Expr::null(ints),
                                    false => read(rng.pick(&shapes), ints),
                                }
                            }
                            a if a == k => element(rng, k),
                            a if a == k.array().expect("array") => array(rng, k),
                            TypeKind::Text => match rng.chance(8) {
                                true => Expr::null(SqlType::TEXT),
                                false => read(rng.pick(&texts), SqlType::TEXT),
                            },
                            _ => match rng.chance(10) {
                                true => Expr::null(SqlType::INT4),
                                false => number(rng.below(6) as i32 - 1),
                            },
                        }
                    })
                    .collect();
                let ty = match f.name() {
                    "array_to_string" | "array_dims" | "concat" | "concat_ws" | "format" => {
                        SqlType::TEXT
                    }
                    "string_to_array" => array_of(SqlType::TEXT),
                    "array_positions" => ints,
                    "array_append" | "array_prepend" | "array_cat" | "array_remove"
                    | "array_replace" | "array_fill" | "trim_array" | "array_larger"
                    | "array_smaller" => array_of(typed(k)),
                    "arrayoverlap" | "arraycontains" | "arraycontained" => SqlType::BOOL,
                    _ => SqlType::INT4,
                };
                // Postgres's `width_bucket` takes values to follow each other without the bytes
                // that align them, so of several that need some it compares garbage.
                let garbage = f.name() == "width_bucket"
                    && k == TypeKind::Macaddr
                    && matches!(&args[1], Expr::Cast { arg, .. } if matches!(&**arg,
                        Expr::Literal { value: Datum::Text(s), .. } if s.contains(',')));
                if !garbage {
                    out.push(call(ArrayOp::Call(f), args, ty));
                }
            }
        }
    }
    recorded::check("arrays_functions", &out);
}
