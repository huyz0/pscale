//! Values of every type made into `json` and `jsonb`, alone and as items and
//! keys, against recorded answers of Postgres 17 (AC-201).

mod common;

use common::jsons::{GOT, got_in, quote};
use common::recorded;
use pscale_exec::arrays::{ArrayFunc, ArrayOp};
use pscale_exec::expr::Expr;
use pscale_exec::scalar::Style;
use pscale_exec::scalar::bytes::ByteaOutput;
use pscale_exec::scalar::datetime::{DateOrder, DateOutput, DateStyle};
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops::cast;
use pscale_exec::scalar::tz::Zone;
use pscale_exec::testgen::Rng;
use pscale_exec::types::{Datum, SqlType, TypeKind};

/// Values of each type.
const VALUES: &[(&str, &[&str])] = &[
    ("boolean", &["t", "f"]),
    ("smallint", &["0", "-32768", "7"]),
    ("integer", &["2147483647", "-2147483648", "100"]),
    (
        "bigint",
        &["-9223372036854775808", "9223372036854775807", "0"],
    ),
    (
        "real",
        &["1.5", "NaN", "-Infinity", "1e30", "-0", "0.1", "1e-20"],
    ),
    (
        "double precision",
        &[
            "1",
            "Infinity",
            "1e300",
            "-1e-7",
            "-0",
            "0.1",
            "123456789012345680",
        ],
    ),
    (
        "numeric",
        &[
            "1.50",
            "NaN",
            "-Infinity",
            "0.000",
            "-12345678901234567890.123",
            "1e30",
        ],
    ),
    ("text", &["", "a\"b\\c\n\u{1}é😄", "null", "x"]),
    ("character varying", &["v\tv", "1"]),
    ("character(4)", &["ab", "abcd", ""]),
    ("bytea", &["\\x00ff22", "", "a\"b\\\\"]),
    ("uuid", &["a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"]),
    ("oid", &["0", "4294967295"]),
    (
        "date",
        &[
            "1999-01-08",
            "infinity",
            "-infinity",
            "0044-03-15 BC",
            "12345-06-07",
        ],
    ),
    (
        "timestamp without time zone",
        &[
            "1999-01-08 04:05:06.7",
            "infinity",
            "0044-03-15 01:02:03 BC",
            "2020-02-29",
        ],
    ),
    (
        "timestamp with time zone",
        &[
            "1999-01-08 04:05:06.789012+00",
            "-infinity",
            "2020-07-01 12:00+03",
            "0044-03-15 01:02:03+00 BC",
            "1800-01-01 00:00+00",
        ],
    ),
    ("time without time zone", &["04:05:06.7", "24:00"]),
    ("time with time zone", &["04:05:06+05:30", "00:00-08"]),
    ("interval", &["1 year 2 days -03:04:05.6", "0", "infinity"]),
    (
        "json",
        &[
            "{\"b\" : [1, \"\\u0041\"], \"b\":2}",
            " null ",
            "\"s\"",
            "[ ]",
            "\"\\u0000\"",
        ],
    ),
    (
        "jsonb",
        &["{\"b\" : [1.50], \"a\":null}", "null", "\"s\"", "[]", "3"],
    ),
];

/// Arrays whose items are written as values are.
const ARRAYS: &[(&str, &[&str])] = &[
    (
        "integer[]",
        &[
            "{}",
            "{1,NULL,3}",
            "{{1,2},{3,4}}",
            "[2:3]={7,8}",
            "{{{1},{2}},{{3},{4}}}",
        ],
    ),
    (
        "text[]",
        &["{a,\"b \\\"c\\\"\",NULL,null}", "{{a,b,c}}", "{}"],
    ),
    ("boolean[]", &["{t,NULL,f}"]),
    ("double precision[]", &["{1,NaN,1e20}"]),
    ("date[]", &["{1999-01-08,infinity}"]),
    (
        "timestamp with time zone[]",
        &["{{2020-07-01 12:00+03},{1999-01-08 00:00+00}}"],
    ),
    ("json[]", &["{\"{\\\"a\\\" : 1}\",\"[1 ,2]\",NULL}"]),
    ("jsonb[]", &["{\"{\\\"a\\\" : 1}\",\"[1 ,2]\",\"3\"}"]),
    ("numeric[]", &["{1.50,-2,NaN}"]),
    ("bytea[]", &["{\"\\\\x01\"}"]),
];

fn kind_of(name: &str) -> SqlType {
    let (name, array) = match name.strip_suffix("[]") {
        Some(name) => (name, true),
        None => (name, false),
    };
    let ty = match name {
        "character(4)" => SqlType::bpchar(4),
        name => {
            let kind = TypeKind::ALL
                .iter()
                .find(|k| SqlType::of(**k).to_string() == name);
            SqlType::of(*kind.unwrap_or_else(|| panic!("a type named {name}")))
        }
    };
    match array {
        true => SqlType::of(ty.kind.array().expect("an array type")),
        false => ty,
    }
}

/// A value as Postgres writes it and as it is here.
type Given = (String, Expr);

fn given(name: &str, text: &str, env: &Env<'_>) -> Given {
    let ty = kind_of(name);
    let value = cast(&Datum::Text(text.into()), ty, env).unwrap_or_else(|e| panic!("{text}: {e}"));
    (
        format!("{}::{name}", quote(text)),
        Expr::Literal { value, ty },
    )
}

fn call(f: ArrayFunc, args: Vec<Expr>) -> Expr {
    let ty = if f.name().contains("jsonb") {
        SqlType::JSONB
    } else {
        SqlType::JSON
    };
    let op = ArrayOp::Call(f);
    Expr::Array { op, args, ty }
}

fn function(oid: u32) -> ArrayFunc {
    ArrayFunc::by_oid(oid).expect("a function")
}

/// A call of a function of any number of arguments.
fn build(name: &str, oid: u32, args: &[Given]) -> Given {
    let sql: Vec<&str> = args.iter().map(|a| a.0.as_str()).collect();
    let values = args.iter().map(|a| a.1.clone()).collect();
    (
        format!("{name}({})", sql.join(", ")),
        call(function(oid), values),
    )
}

const BUILD: [(&str, u32); 4] = [
    ("json_build_array", 3198),
    ("json_build_object", 3200),
    ("jsonb_build_array", 3271),
    ("jsonb_build_object", 3273),
];

fn questions(env: &Env<'_>) -> Vec<Given> {
    let mut asked = Vec::new();
    let each = |of: &[(&str, &[&str])]| {
        let all = of.iter();
        all.flat_map(|(ty, all)| all.iter().map(|v| given(ty, v, env)).collect::<Vec<_>>())
            .collect::<Vec<_>>()
    };
    let (values, arrays) = (each(VALUES), each(ARRAYS));
    let null = ("null::integer".to_owned(), Expr::null(SqlType::INT4));
    let key = given("text", "k", env);
    for v in values.iter().chain(&arrays).chain([&null]) {
        asked.push(build("to_json", 3176, std::slice::from_ref(v)));
        asked.push(build("to_jsonb", 3787, std::slice::from_ref(v)));
        for (name, oid) in BUILD {
            asked.push(build(name, oid, &[v.clone(), v.clone()]));
        }
        let pair = [key.clone(), v.clone()];
        asked.push(build(BUILD[1].0, BUILD[1].1, &pair));
        asked.push(build(BUILD[3].0, BUILD[3].1, &pair));
    }
    for (sql, a) in &arrays {
        let array = &[(sql.clone(), a.clone())];
        asked.push(build("array_to_json", 3153, array));
        for lines in [true, false] {
            let lines = (lines.to_string(), Expr::lit(Datum::Bool(lines)));
            asked.push(build("array_to_json", 3154, &[array[0].clone(), lines]));
        }
        for (name, oid) in BUILD {
            let f = ArrayFunc::variadic(oid).expect("a variadic function");
            asked.push((format!("{name}(variadic {sql})"), call(f, vec![a.clone()])));
        }
    }
    for (name, oid) in BUILD {
        asked.push(build(name, oid + 1, &[]));
        asked.push(build(name, oid, std::slice::from_ref(&key)));
    }
    let mut rng = Rng::new(3176);
    let all: Vec<&Given> = values.iter().chain(&arrays).chain([&null]).collect();
    for _ in 0..150 {
        let n = 2 * rng.below(10) as usize;
        let mut args: Vec<Given> = Vec::new();
        for _ in 0..n / 2 {
            args.push(rng.pick(&values).clone());
            args.push((*rng.pick(&all)).clone());
        }
        for (name, oid) in BUILD.into_iter().filter(|_| n > 0) {
            asked.push(build(name, oid, &args));
        }
    }
    asked
}

fn check(name: &str, set: &str, style: Style) {
    let env = Env {
        style: &style,
        ..Env::default()
    };
    let asked = questions(&env);
    let ours: Vec<String> = asked.iter().map(|(_, e)| got_in(e, &env)).collect();
    let queries: Vec<String> = asked
        .iter()
        .map(|(sql, _)| format!("SELECT pg_temp.got({})", quote(sql)))
        .collect();
    recorded::check_answers(name, &format!("{GOT}{set}"), &queries, &ours);
}

#[test]
fn values_become_json_as_in_postgres() {
    check("json_make", "", Style::default());
}

#[test]
fn a_session_changes_what_of_it_postgres_changes() {
    let set = "SET timezone = 'Asia/Kolkata'; SET datestyle = 'German, DMY'; \
        SET extra_float_digits = 0; SET bytea_output = 'escape';";
    let style = Style {
        date: DateStyle {
            output: DateOutput::German,
            order: DateOrder::Dmy,
        },
        bytea: ByteaOutput::Escape,
        float_digits: 0,
        zone: Zone::named(b"Asia/Kolkata").expect("a zone"),
        ..Style::default()
    };
    check("json_make_session", set, style);
}
