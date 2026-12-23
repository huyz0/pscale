//! What the oracles of `json` and `jsonb` functions share: random documents,
//! and what an expression gives, there and here.

use pscale_exec::ExecError;
use pscale_exec::arrays::ArrayOp;
use pscale_exec::expr::Expr;
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::scalar::ops::to_text;
use pscale_exec::testgen::{Rng, json};
use pscale_exec::types::{Datum, SqlType, TypeKind};

/// An expression's text, or the error it raises.
pub const GOT: &str = r"
CREATE FUNCTION pg_temp.got(e text) RETURNS text LANGUAGE plpgsql AS $f$
DECLARE r text; d text; s text; m text;
BEGIN
  EXECUTE 'SELECT (' || e || ')::text' INTO r;
  RETURN coalesce('=' || r, 'null');
EXCEPTION WHEN others THEN
  GET STACKED DIAGNOSTICS s = RETURNED_SQLSTATE, m = MESSAGE_TEXT, d = PG_EXCEPTION_DETAIL;
  RETURN s || '|' || m || '|' || d;
END $f$;
";

/// A string literal.
pub fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// The same as an expression.
pub fn text(s: &str) -> Expr {
    Expr::lit(Datum::Text(s.into()))
}

/// What an expression gives here, written as `GOT` does.
pub fn got(e: &Expr) -> String {
    got_in(e, &Env::default())
}

/// The same in a session.
pub fn got_in(e: &Expr, env: &Env<'_>) -> String {
    let show = |d: Datum| match d {
        Datum::Null => "null".into(),
        d => {
            let mut s = String::from("=");
            to_text(&d, env.style, &mut s);
            s
        }
    };
    let refused = |e: ExecError| {
        let detail = e.detail.as_deref().unwrap_or_default();
        format!("{}|{}|{detail}", e.state.code(), e.message)
    };
    eval_row(e, &[], env).map_or_else(refused, show)
}

/// A document that mostly has parts to be found.
pub fn document(rng: &mut Rng) -> String {
    let part = |rng: &mut Rng| match rng.below(3) {
        0 => json(rng),
        1 => format!("[{}, {},{}]", json(rng), json(rng), json(rng)),
        _ => format!(
            "{{\"a\":{}, \"b\" :{},\"a\": {}}}",
            json(rng),
            json(rng),
            json(rng)
        ),
    };
    let (x, y, z) = (part(rng), part(rng), part(rng));
    match rng.below(4) {
        0 => x,
        1 => format!("[{x},{y} , {z}]"),
        _ => format!("{{\"a\":{x},\"b\":{y},\"a\":{z}}}"),
    }
}

/// A `text[]` of these, as Postgres writes it and as it is here.
pub fn texts(of: &[Option<&str>]) -> (String, Expr) {
    let args = of.iter().map(|p| match p {
        Some(p) => text(p),
        None => Expr::null(SqlType::TEXT),
    });
    let array = Expr::Array {
        op: ArrayOp::Build { nested: false },
        args: args.collect(),
        ty: SqlType::of(TypeKind::Text.array().expect("text[]")),
    };
    let list: Vec<String> = of.iter().map(|p| p.map_or("null".into(), quote)).collect();
    (format!("array[{}]::text[]", list.join(",")), array)
}
