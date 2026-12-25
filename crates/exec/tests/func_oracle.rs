//! Every function of the table against recorded answers of Postgres 17:
//! its name, what it takes and what it gives, on values that are ordinary,
//! at an edge or refused (AC-205).

mod common;

#[allow(dead_code, reason = "only the names are used here")]
#[path = "common/parts.rs"]
mod parts;
#[path = "common/values.rs"]
mod values;

use common::recorded;
use pscale_exec::expr::{Expr, Func};
use pscale_exec::testgen::Rng;
use pscale_exec::types::{Datum, SqlType, TypeKind};
use values::{asks_catalog, values};

/// Functions of a template.
const FORMATS: [&str; 3] = ["to_char", "to_date", "to_number"];

/// Whether `regex_oracle` has it.
fn is_pattern(f: Func) -> bool {
    f.name().contains("regex") || f.name().contains("_escape") || f.oid() == 2073
}

/// The most calls of one function.
const CALLS: usize = 100;

fn typed(v: &str, kind: TypeKind) -> Expr {
    Expr::lit(Datum::Text(v.into())).cast(SqlType::of(kind))
}

/// Calls on every combination of the values, or on some of them where
/// there are too many.
fn calls(func: Func, rng: &mut Rng, out: &mut Vec<Expr>) {
    let pools: Vec<_> = func.args().iter().map(|k| values(func, *k)).collect();
    let all: usize = pools.iter().map(|p| p.len()).product();
    for n in 0..all.min(CALLS) {
        let mut at = if all <= CALLS {
            n
        } else {
            rng.below(all as u64) as usize
        };
        let mut args = Vec::new();
        for (pool, kind) in pools.iter().zip(func.args()) {
            args.push(typed(pool[at % pool.len()], *kind));
            at /= pool.len();
        }
        out.push(Expr::Func { func, args });
    }
    // A strict function of any null is null; the others say.
    for null in 0..func.args().len() {
        let args = func.args().iter().zip(&pools).enumerate();
        let args = args.map(|(i, (kind, pool))| {
            if i == null {
                Expr::null(SqlType::of(*kind))
            } else {
                typed(pool[0], *kind)
            }
        });
        out.push(Expr::Func {
            func,
            args: args.collect(),
        });
    }
}

#[test]
fn functions_match_recorded_postgres() {
    let mut rng = Rng::new(1);
    let mut out = Vec::new();
    // `parts_oracle`, `format_oracle`, `regex_oracle`, `name_oracle` and `json_access_oracle` have
    // the others, and a session's functions answer differently each time.
    let asks = ["statement_timestamp", "version", "current_setting"];
    let who = [
        "current_user",
        "session_user",
        "current_database",
        "current_schema",
    ];
    let session = |f: &Func| {
        let name = f.name();
        // What is there to be named is the server's to know.
        let objects = asks_catalog(*f) || name == "pg_get_serial_sequence";
        f.is_volatile() || asks.contains(&name) || who.contains(&name) || objects
    };
    let here = |f: &Func| !session(f) && (f.is_strict() || f.name() == "quote_nullable");
    let whole = ["jsonb_pretty", "jsonb_contains", "jsonb_contained"];
    let elsewhere = |f: &Func| {
        let name = f.name();
        // `vector_oracle` has those that pgvector adds, `search_oracle` those of text search.
        let added = f.oid() >= 9000 || common::is_search(*f);
        let access = name.starts_with("json") && !whole.contains(&name);
        let encoded = name.starts_with("convert") || f.oid() == 1713 || name == "char";
        access
            || added
            || encoded
            || parts::NAMES.contains(&name)
            || FORMATS.contains(&name)
            || is_pattern(*f)
    };
    for func in Func::all().filter(|f| here(f) && !elsewhere(f)) {
        calls(func, &mut rng, &mut out);
    }
    recorded::check_near("functions", &out);
}

/// Arguments of any type: values, and nulls.
fn mixed() -> Vec<Expr> {
    vec![
        typed("a'b\\", TypeKind::Text),
        Expr::null(SqlType::TEXT),
        typed("t", TypeKind::Bool),
        typed("-12", TypeKind::Int4),
        typed("1.50", TypeKind::Numeric),
        typed("0.1", TypeKind::Float8),
        typed("ab", TypeKind::Text).cast(SqlType::bpchar(4)),
        typed("\\x00ff", TypeKind::Bytea),
        Expr::null(SqlType::INT4),
        typed("2024-02-29", TypeKind::Date),
    ]
}

#[test]
fn functions_of_any_type_match_recorded_postgres() {
    let mut out = Vec::new();
    let mut call = |oid: u32, args: Vec<Expr>| {
        let func = Func::by_oid(oid).expect("in the table");
        out.push(Expr::Func { func, args });
    };
    for from in 0..mixed().len() {
        for len in 1..=mixed().len() - from {
            let args = mixed()[from..from + len].to_vec();
            for oid in [438, 440, 3058] {
                call(oid, args.clone());
            }
            let by = |by: Expr| std::iter::once(by).chain(args.clone()).collect();
            call(3059, by(typed(", ", TypeKind::Text)));
            call(3059, by(Expr::null(SqlType::TEXT)));
        }
    }
    let formats = [
        "",
        "plain",
        "%%",
        "%",
        "%s",
        "%I",
        "%L",
        "%s %s",
        "%2$s %1$s",
        "%3$s %s",
        "%2$s %s %s",
        "%0$s",
        "%9$s",
        "%10s|",
        "%-10s|",
        "%*s|",
        "%-*s|",
        "%*2$s|",
        "%4$*3$s|",
        "%4$-*3$L|",
        "%*0$s",
        "%*2s",
        "%*",
        "%5",
        "%1$",
        "%-",
        "%y",
        "%é",
        "%2$-5s|",
        "%1$s",
        "%99999999999s",
        "%--5s|",
        "%-5$s",
        "é%5sé",
        "%*4$s",
        "%1$*1$s",
        "%5$s",
        "%5$I",
        "%6$L",
    ];
    for f in formats {
        for from in 0..mixed().len() {
            let args = mixed().into_iter().skip(from).take(5);
            let args = std::iter::once(typed(f, TypeKind::Text)).chain(args);
            call(3539, args.collect());
        }
        call(3540, vec![typed(f, TypeKind::Text)]);
    }
    call(
        3539,
        vec![Expr::null(SqlType::TEXT), typed("1", TypeKind::Int4)],
    );
    recorded::check("functions_any", &out);
}
