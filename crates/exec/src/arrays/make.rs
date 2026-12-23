//! Functions that make `json` and `jsonb` of values of any type.

use super::call::{Arg, Cx, Sink, array};
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::json::make::Maker;
use crate::types::TypeKind;
use crate::types::jsonb::{Shape, build};

/// A value and its kind, not null.
type Given<'a> = (TypeKind, Arg<'a>);

fn maker<'c, 't>(cx: &Cx<'c>, text: &'t mut String) -> Maker<'c, 't> {
    Maker {
        style: cx.env.style,
        budget: cx.env.budget,
        text,
    }
}

pub(super) fn to_json(cx: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    maker(cx, out.text).json(cx.kinds[0], args[0], out.out)?;
    Ok(true)
}

pub(super) fn to_jsonb(cx: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    if let (TypeKind::Jsonb, Some(b)) = (cx.kinds[0], args[0]) {
        return out.give(b);
    }
    let mut make = maker(cx, out.text);
    build(out.out, |to| make.jsonb(cx.kinds[0], args[0], to))?;
    Ok(true)
}

pub(super) fn array_to_json(cx: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let lines = args.get(1).copied().flatten().is_some_and(|b| b[0] != 0);
    maker(cx, out.text).array(&array(args[0]), lines, out.out)?;
    Ok(true)
}

/// Runs `$body` on what a function is given: the arguments themselves, or
/// the items of the array that is `VARIADIC`.
macro_rules! given {
    ($name:ident, $variadic:ident, $body:path) => {
        pub(super) fn $name(cx: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
            $body(cx, args.len(), |i| (cx.kinds[i], args[i]), out).map(|()| true)
        }

        pub(super) fn $variadic(
            cx: &Cx<'_>,
            args: &[Arg<'_>],
            out: &mut Sink<'_, '_>,
        ) -> Result<bool> {
            let a = array(args[0]);
            $body(cx, a.len(), |i| (a.element(), a.item(i)), out).map(|()| true)
        }
    };
}

given!(json_array, json_array_of, write_array);
given!(json_object, json_object_of, write_object);
given!(jsonb_array, jsonb_array_of, build_array);
given!(jsonb_object, jsonb_object_of, build_object);

fn write_array<'a>(
    cx: &Cx<'_>,
    n: usize,
    given: impl Fn(usize) -> Given<'a>,
    out: &mut Sink<'_, '_>,
) -> Result<()> {
    let mut make = maker(cx, out.text);
    out.out.byte(b'[')?;
    for i in 0..n {
        if i > 0 {
            out.out.put(b", ")?;
        }
        let (kind, value) = given(i);
        make.json(kind, value, out.out)?;
    }
    out.out.byte(b']')
}

fn build_array<'a>(
    cx: &Cx<'_>,
    n: usize,
    given: impl Fn(usize) -> Given<'a>,
    out: &mut Sink<'_, '_>,
) -> Result<()> {
    let mut make = maker(cx, out.text);
    build(out.out, |to| {
        to.begin(Shape::Array)?;
        for (kind, value) in (0..n).map(given) {
            make.jsonb(kind, value, to)?;
        }
        to.end();
        Ok(())
    })
}

/// Each argument but the last with the one after it must be a pair.
fn paired(n: usize, hint: &'static str) -> Result<()> {
    if n.is_multiple_of(2) {
        return Ok(());
    }
    let message = "argument list must have even number of elements";
    Err(ExecError::new(SqlState::InvalidParameterValue, message).with_hint(hint))
}

fn write_object<'a>(
    cx: &Cx<'_>,
    n: usize,
    given: impl Fn(usize) -> Given<'a>,
    out: &mut Sink<'_, '_>,
) -> Result<()> {
    paired(
        n,
        "The arguments of json_build_object() must consist of alternating keys and values.",
    )?;
    let mut make = maker(cx, out.text);
    out.out.byte(b'{')?;
    for i in (0..n).step_by(2) {
        if i > 0 {
            out.out.put(b", ")?;
        }
        let (kind, Some(key)) = given(i) else {
            return Err(ExecError::new(
                SqlState::NullValueNotAllowed,
                "null value not allowed for object key",
            ));
        };
        make.json_key(kind, key, out.out)?;
        out.out.put(b" : ")?;
        let (kind, value) = given(i + 1);
        make.json(kind, value, out.out)?;
    }
    out.out.byte(b'}')
}

fn build_object<'a>(
    cx: &Cx<'_>,
    n: usize,
    given: impl Fn(usize) -> Given<'a>,
    out: &mut Sink<'_, '_>,
) -> Result<()> {
    paired(
        n,
        "The arguments of jsonb_build_object() must consist of alternating keys and values.",
    )?;
    let mut make = maker(cx, out.text);
    build(out.out, |to| {
        to.begin(Shape::Object)?;
        for i in (0..n).step_by(2) {
            let (kind, Some(key)) = given(i) else {
                let message = format!("argument {}: key must not be null", i + 1);
                return Err(ExecError::new(SqlState::InvalidParameterValue, message));
            };
            make.jsonb_key(kind, key, to)?;
            let (kind, value) = given(i + 1);
            make.jsonb(kind, value, to)?;
        }
        to.end();
        Ok(())
    })
}
