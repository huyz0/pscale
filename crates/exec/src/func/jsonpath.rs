//! Functions that evaluate a path over a `jsonb`, behind `@?` and `@@` too.
//! A path is read when it changes, for most batches once.

use std::cell::RefCell;

use super::kernel::{
    Arg, Bool, JsonPath, Jsonb, Out, Reader, Ret, one_or_null, partial, some_bytes,
};
use super::{Entry, Run};
use crate::error::{ExecError, Result, SqlState};
use crate::eval::Val;
use crate::scalar::eval::Env;
use crate::scalar::jsonpath::Path;
use crate::scalar::jsonpath::run::{Call, Kept, Value, exists, matches, query};
use crate::types::jsonb::{Item, Shape, build};
use crate::types::{Datum, SqlType, TypeKind};

/// The calls for the rows of a batch: with a document, a path and, unless
/// it is for an operator, its variables and whether errors are hidden.
struct Calls<'a> {
    docs: Reader<'a, Jsonb>,
    paths: Reader<'a, JsonPath>,
    more: Option<(Reader<'a, Jsonb>, Reader<'a, Bool>)>,
    env: &'a Env<'a>,
    /// The path read last, and its text.
    last: RefCell<(Option<&'a [u8]>, Path)>,
    kept: RefCell<Kept<'a>>,
}

impl<'a> Calls<'a> {
    fn new(args: &'a [Val<'_>], env: &'a Env<'a>) -> Calls<'a> {
        Calls {
            docs: Reader::new(&args[0]),
            paths: Reader::new(&args[1]),
            more: match args {
                [_, _, vars, silent] => Some((Reader::new(vars), Reader::new(silent))),
                _ => None,
            },
            env,
            last: RefCell::default(),
            kept: RefCell::new(Kept::new(env.budget)),
        }
    }

    /// Runs `f` with row `i`'s call, whose errors `hidden` says it hides.
    #[inline]
    fn with<R>(
        &self,
        i: usize,
        f: impl FnOnce(Call<'_>, &Env<'_>, &mut Kept<'_>) -> Result<R>,
    ) -> Result<R> {
        let text = self.paths.get(i);
        let last = &mut *self.last.borrow_mut();
        if last.0 != Some(text) {
            last.0 = None;
            last.1.read(text, self.env.budget)?;
            last.0 = Some(text);
        }
        let more = self.more.as_ref();
        let call = Call {
            doc: self.docs.get(i),
            path: &last.1,
            vars: more.map(|(vars, _)| vars.get(i)),
            silent: more.is_none_or(|(_, silent)| silent.get(i)),
        };
        f(call, self.env, &mut self.kept.borrow_mut())
    }

    fn exists(&self, i: usize) -> Result<Option<bool>> {
        self.with(i, exists)
    }

    /// `jsonb_path_match`
    fn matches(&self, i: usize) -> Result<Option<bool>> {
        self.with(i, |call, env, kept| {
            if let Some(is) = matches(call, env, kept)? {
                return Ok(is);
            }
            query(call, env, kept, |values| {
                if let [v] = values
                    && let Some(is) = v.item().and_then(Item::truth)
                {
                    return Ok(is);
                }
                if call.silent {
                    return Ok(None);
                }
                Err(ExecError::new(
                    SqlState::SingletonSqlJsonItemRequired,
                    "single boolean result is expected",
                ))
            })
        })
    }

    fn first(&self, i: usize, out: &mut Out<'_>) -> Result<bool> {
        self.with(i, |call, env, kept| {
            query(call, env, kept, |values| match values.first() {
                Some(v) => v.write(out).map(|()| true),
                None => Ok(false),
            })
        })
    }

    fn array(&self, i: usize, out: &mut Out<'_>) -> Result<bool> {
        self.with(i, |call, env, kept| {
            query(call, env, kept, |values| list(values, out))
        })
        .map(|()| true)
    }
}

/// Runs `f` with the call of one row.
fn alone<R>(args: &[Datum], env: &Env<'_>, f: impl FnOnce(&Calls<'_>) -> Result<R>) -> Result<R> {
    let kinds = [
        TypeKind::Jsonb,
        TypeKind::JsonPath,
        TypeKind::Jsonb,
        TypeKind::Bool,
    ];
    let args: Vec<Val<'_>> = (args.iter().zip(kinds))
        .map(|(d, kind)| Val::Const(d.clone(), SqlType::of(kind)))
        .collect();
    f(&Calls::new(&args, env))
}

/// Writes the array of `values`.
fn list(values: &[Value<'_>], out: &mut Out<'_>) -> Result<()> {
    build(out, |to| {
        to.begin(Shape::Array)?;
        values.iter().try_for_each(|v| v.push(to))?;
        to.end();
        Ok(())
    })
}

const OPERANDS: &[TypeKind] = &[TypeKind::Jsonb, TypeKind::JsonPath];
const ALL: &[TypeKind] = &[
    TypeKind::Jsonb,
    TypeKind::JsonPath,
    TypeKind::Jsonb,
    TypeKind::Bool,
];

macro_rules! paths {
    ($($oid:literal $name:literal $args:ident -> $ret:ident = $f:ident;)*) => {
        pub(super) static TABLE: &[Entry] = &[$(Entry {
            oid: $oid,
            name: $name,
            args: $args,
            ret: TypeKind::$ret,
            stable: false,
            run: paths!(@run $ret $f),
        },)*];
    };
    (@run Bool $f:ident) => {
        Run::Partial(
            |args, n, sel, env| {
                let calls = Calls::new(args, env);
                partial::<Bool>(args, n, sel, |i| Ok(calls.$f(i)?.map(u8::from)))
            },
            |args, env| {
                let is = alone(args, env, |c| c.$f(0))?;
                Ok(is.map_or(Datum::Null, |is| Bool::datum(is.into())))
            },
        )
    };
    (@run Jsonb $f:ident) => {
        Run::Partial(
            |args, n, sel, env| {
                let calls = Calls::new(args, env);
                some_bytes(<Jsonb as Arg>::KIND, args, n, sel, env.budget, |i, out| {
                    calls.$f(i, out)
                })
            },
            |args, env| {
                alone(args, env, |c| {
                    one_or_null(TypeKind::Jsonb, env.budget, |out| c.$f(0, out))
                })
            },
        )
    };
}

paths! {
    4005 "jsonb_path_exists" ALL -> Bool = exists;
    4010 "jsonb_path_exists_opr" OPERANDS -> Bool = exists;
    4009 "jsonb_path_match" ALL -> Bool = matches;
    4011 "jsonb_path_match_opr" OPERANDS -> Bool = matches;
    4007 "jsonb_path_query_array" ALL -> Jsonb = array;
    4008 "jsonb_path_query_first" ALL -> Jsonb = first;
}

impl Item<'_> {
    /// Whether it is true; within, `None` for `null`. Of other values
    /// there is no telling.
    fn truth(self) -> Option<Option<bool>> {
        use crate::types::jsonb::Tag;
        match self.tag {
            Tag::True => Some(Some(true)),
            Tag::False => Some(Some(false)),
            Tag::Null => Some(None),
            _ => None,
        }
    }
}
