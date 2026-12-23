//! `j -> 'a' -> 0 ->> 'b'`: several steps into a document at once, so that what is between them is
//! not written to a column only to be read again.

use std::borrow::Cow;

use super::select::value;
use super::{Val, eval};
use crate::batch::{Batch, Sel, Values};
use crate::error::Result;
use crate::expr::Expr;
use crate::func::Func;
use crate::func::out::some_bytes;
use crate::scalar::eval::Env;
use crate::scalar::json::get::{self, Step};
use crate::types::jsonb::{Item, JsonbRef};
use crate::types::{Datum, TypeKind};

/// The most steps that are taken at once.
const MOST: usize = 8;

/// Whether `f` is `->` or `->>`, of `json` or `jsonb`.
fn is_step(f: Func) -> bool {
    matches!(
        f.oid(),
        3947 | 3948 | 3949 | 3950 | 3478 | 3214 | 3215 | 3216
    )
}

/// The keys and places of a chain of two steps or more, the last first, and what it starts from.
/// `None` for any other expression, or if a step is not the same for every row.
fn chain<'e>(e: &'e Expr, env: &Env<'e>) -> Option<(&'e Expr, Vec<Cow<'e, Datum>>)> {
    let step = |e: &'e Expr| match e {
        Expr::Func { func, args } if is_step(*func) => Some((&args[0], &args[1])),
        _ => None,
    };
    let (mut from, last) = step(e)?;
    step(from)?;
    let mut steps = vec![value(last, env)?];
    while let Some((inner, key)) = step(from).filter(|_| steps.len() < MOST) {
        steps.push(value(key, env)?);
        from = inner;
    }
    let known = |d: &Cow<'_, Datum>| matches!(**d, Datum::Text(_) | Datum::Int4(_));
    steps.iter().all(known).then_some((from, steps))
}

fn as_step<'a>(d: &'a Datum) -> Step<'a> {
    match d {
        Datum::Int4(at) => Step::Element(*at),
        d => Step::Key(d.bytes().unwrap_or_default()),
    }
}

/// What a step from a value in a `jsonb` leads to.
#[inline]
fn next<'a>(v: Item<'a>, step: &Step<'_>) -> Option<Item<'a>> {
    match (v.container(), step) {
        (Some(of), Step::Key(key)) => of.get(key),
        (Some(of), Step::Element(at)) => of.element(*at),
        // By itself a scalar is an array of one.
        (None, Step::Element(0 | -1)) => Some(v),
        (None, _) => None,
    }
}

/// The values of `e` if it is such a chain.
pub(super) fn steps<'b>(
    e: &Expr,
    batch: &'b Batch,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Option<Val<'b>>> {
    let Some((from, mut keys)) = chain(e, env) else {
        return Ok(None);
    };
    let Expr::Func { func, .. } = e else {
        return Ok(None);
    };
    keys.reverse();
    let steps: Vec<Step<'_>> = keys.iter().map(|d| as_step(d)).collect();
    let (Some((first, rest)), Some((last, before))) = (steps.split_first(), steps.split_last())
    else {
        return Ok(None);
    };
    let args = [eval(from, batch, sel, env)?];
    let Val::Col(c) = &args[0] else {
        return Ok(None);
    };
    let Values::Bytes { .. } = &c.values else {
        return Ok(None);
    };
    let ty = func.ret().kind;
    let text = ty == TypeKind::Text;
    let (n, budget) = (batch.len, env.budget);
    if c.ty.kind == TypeKind::Json {
        return some_bytes(ty, &args, n, sel, budget, |i, out| {
            let mut v = c.values.bytes(i);
            for step in before {
                match get::look(v, step)? {
                    Some(inner) => v = inner,
                    None => return Ok(false),
                }
            }
            match text {
                true => get::json_text(v, last, out),
                false => get::json(v, last, out),
            }
        })
        .map(Some);
    }
    some_bytes(ty, &args, n, sel, budget, |i, out| {
        let of = JsonbRef::of(c.values.bytes(i));
        let found = match first {
            Step::Key(key) => of.get(key),
            Step::Element(at) => of.element(*at),
        };
        let found = rest.iter().try_fold(found, |v, step| Some(next(v?, step)));
        match text {
            true => get::give_text(found.flatten(), out),
            false => get::give(found.flatten(), out),
        }
    })
    .map(Some)
}
