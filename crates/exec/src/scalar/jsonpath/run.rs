//! What a path finds in a document (`jsonpath_exec.c`).

mod direct;
mod many;
mod method;
mod predicate;
#[cfg(test)]
mod tests;
mod times;
mod value;

pub(crate) use value::{Kept, Made, Seq, Value};

use super::{Id, Node, Op, Path, too_deep};
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::eval::Env;
use crate::scalar::patterns::go_on;
use crate::types::jsonb::{Item, JsonbRef, Shape};

/// How deep evaluation nests, in the path and in the document together, so
/// that it fits in the stack a server's threads have.
const MAX_NESTED: u32 = 12_000;

/// How many steps are taken between two questions whether to go on.
const STEPS: u32 = 256;

/// Why a part of a path has no value.
pub(super) enum Fault {
    /// An error that the caller hides, as `silent` and predicates do.
    Hidden,
    /// One that ends the query.
    Raised(ExecError),
}

impl From<ExecError> for Fault {
    fn from(e: ExecError) -> Fault {
        Fault::Raised(e)
    }
}

type Found<T> = Result<T, Fault>;

/// Where a path's values go; `None` where one is as good as many.
type Into<'f, 'r> = Option<&'f mut Seq<'r>>;

/// A call of one of the functions.
#[derive(Clone, Copy)]
pub(crate) struct Call<'r> {
    pub(crate) doc: &'r [u8],
    pub(crate) path: &'r Path,
    /// The object of its variables; the operators have none.
    pub(crate) vars: Option<&'r [u8]>,
    pub(crate) silent: bool,
    /// Whether it may use the session's time zone, as `_tz` functions do.
    pub(crate) zoned: bool,
}

/// A path that is being evaluated (`JsonPathExecContext`).
struct Run<'r, 'k, 'e> {
    path: &'r Path,
    root: Value<'r>,
    /// `@`
    current: Value<'r>,
    vars: Option<JsonbRef<'r>>,
    vars_at: usize,
    env: &'k Env<'k>,
    kept: &'k mut Kept<'e>,
    /// Where the next value made is kept.
    made: &'r Made,
    throws: bool,
    zoned: bool,
    /// Whether a value of another shape than an accessor is for is nothing,
    /// rather than an error.
    ignores: bool,
    /// How many elements the array has whose subscript is evaluated.
    size: i64,
    /// Where the document ends that `keyvalue()` counts from, and its
    /// number.
    base: (usize, i64),
    /// The number of the next that `keyvalue()` makes.
    next_base: i64,
    depth: u32,
}

/// Whether the path has a value; `None` for an error that is hidden.
pub(crate) fn exists(call: Call<'_>, env: &Env<'_>, kept: &mut Kept<'_>) -> Result<Option<bool>> {
    let made = Made::default();
    let mut run = Run::new(call, env, kept, &made)?;
    let (first, root) = (run.path.first, run.root);
    shown(run.has_any(first, root))
}

/// Whether the predicate that is all of the path holds, or `None` if the path
/// is something else. Unknown and hidden errors are one.
pub(crate) fn matches(
    call: Call<'_>,
    env: &Env<'_>,
    kept: &mut Kept<'_>,
) -> Result<Option<Option<bool>>> {
    let Node { op, next: None } = call.path.node(call.path.first) else {
        return Ok(None);
    };
    if !op.is_predicate() {
        return Ok(None);
    }
    let made = Made::default();
    let mut run = Run::new(call, env, kept, &made)?;
    let (first, root) = (run.path.first, run.root);
    Ok(Some(shown(run.holds(first, root))?.flatten()))
}

/// What `f` makes of the path's values: of those before an error, if that is
/// hidden.
pub(crate) fn query<T>(
    call: Call<'_>,
    env: &Env<'_>,
    kept: &mut Kept<'_>,
    f: impl FnOnce(&[Value<'_>]) -> Result<T>,
) -> Result<T> {
    let made = Made::default();
    let mut run = Run::new(call, env, kept, &made)?;
    let mut seq = Seq::default();
    let (first, root, lax) = (run.path.first, run.root, run.path.lax);
    let done = run.item(Some(first), root, Some(&mut seq), lax);
    let result = shown(done).and_then(|_| f(seq.values()));
    run.kept.give(seq);
    result
}

fn shown<T>(found: Found<T>) -> Result<Option<T>> {
    match found {
        Ok(v) => Ok(Some(v)),
        Err(Fault::Hidden) => Ok(None),
        Err(Fault::Raised(e)) => Err(e),
    }
}

impl<'r, 'k, 'e> Run<'r, 'k, 'e> {
    fn new(
        call: Call<'r>,
        env: &'k Env<'k>,
        kept: &'k mut Kept<'e>,
        made: &'r Made,
    ) -> Result<Run<'r, 'k, 'e>> {
        let vars = call.vars.map(JsonbRef::of);
        if vars.is_some_and(|v| v.shape() != Shape::Object) {
            let e = ExecError::new(
                SqlState::InvalidParameterValue,
                "\"vars\" argument is not an object",
            );
            return Err(e.with_detail(
                "Jsonpath parameters should be encoded as key-value pairs of \"vars\" object.",
            ));
        }
        kept.begin();
        let root = Value::of(Item::whole(call.doc));
        Ok(Run {
            path: call.path,
            root,
            current: root,
            vars,
            vars_at: call.vars.map_or(0, |v| v.as_ptr_range().end.addr()),
            env,
            kept,
            made,
            throws: !call.silent,
            zoned: call.zoned,
            ignores: call.path.lax,
            size: 0,
            base: (0, 0),
            next_base: 1 + i64::from(vars.is_some()),
            depth: 0,
        })
    }

    /// An error, which `message` is written for if someone sees it.
    #[cold]
    fn fault(&self, state: SqlState, message: impl FnOnce() -> String) -> Fault {
        match self.throws {
            true => Fault::Raised(ExecError::new(state, message())),
            false => Fault::Hidden,
        }
    }

    /// The same for a value of another shape than an accessor is for, or
    /// nothing at all.
    fn no_shape(&self, state: SqlState, message: &str) -> Found<bool> {
        match self.ignores {
            true => Ok(false),
            false => Err(self.fault(state, || message.into())),
        }
    }

    /// Notes `n` steps, and asks now and then whether to go on.
    #[inline]
    fn steps(&mut self, n: usize) -> Result<()> {
        self.kept.steps = self.kept.steps.saturating_add(n as u32);
        if self.kept.steps < STEPS {
            return Ok(());
        }
        self.kept.steps = 0;
        go_on(self.env)
    }

    /// Runs `f` one level deeper.
    #[inline]
    fn deeper<T>(&mut self, f: impl FnOnce(&mut Self) -> Found<T>) -> Found<T> {
        self.depth += 1;
        if self.depth > MAX_NESTED {
            return Err(too_deep().into());
        }
        let result = f(self);
        self.depth -= 1;
        result
    }

    /// Follows the path from `at` on with `v` (`executeItem`), and gives
    /// whether it came to a value; that is of no use if they go `into` a
    /// sequence. `unwrap` has an array stand for its elements where an
    /// accessor is for other values.
    fn item(
        &mut self,
        mut at: Option<Id>,
        v: Value<'r>,
        into: Into<'_, 'r>,
        mut unwrap: bool,
    ) -> Found<bool> {
        if let Some(id) = at
            && let Some(passes) = self.passes(id, v, unwrap)
        {
            self.steps(1)?;
            (at, unwrap) = (self.path.node(id).next, self.path.lax);
            if !passes {
                return Ok(false);
            }
            if at.is_none() {
                if let Some(into) = into {
                    self.kept.push(into, v)?;
                }
                return Ok(true);
            }
        }
        let (base, size) = (self.base, self.size);
        let result = self.deeper(|run| run.walk(at, v, into, unwrap));
        (self.base, self.size) = (base, size);
        result
    }

    /// The same: as long as one value follows from another it goes on.
    fn walk(
        &mut self,
        mut at: Option<Id>,
        mut v: Value<'r>,
        mut into: Into<'_, 'r>,
        mut unwrap: bool,
    ) -> Found<bool> {
        let (path, lax) = (self.path, self.path.lax);
        while let Some(id) = at {
            self.steps(1)?;
            let Node { op, next } = path.node(id);
            // No one asks what the value is.
            let any = next.is_none() && into.is_none();
            v = match op {
                Op::Key(key) => {
                    if let Some(object) = v.container(Shape::Object) {
                        let key = path.bytes(key);
                        match object.get(key) {
                            Some(found) => Value::of(found),
                            None if self.ignores => return Ok(false),
                            None => {
                                return Err(self.fault(SqlState::SqlJsonMemberNotFound, || {
                                    let key = String::from_utf8_lossy(key);
                                    format!("JSON object does not contain key \"{key}\"")
                                }));
                            }
                        }
                    } else if unwrap && let Some(array) = v.container(Shape::Array) {
                        return self.each(array, at, into, false);
                    } else {
                        return self.no_shape(
                            SqlState::SqlJsonMemberNotFound,
                            "jsonpath member accessor can only be applied to an object",
                        );
                    }
                }
                Op::Root => {
                    self.base = (end(self.root), 0);
                    self.root
                }
                Op::Current => self.current,
                Op::AnyArray => match v.container(Shape::Array) {
                    Some(array) => return self.each(array, next, into, lax),
                    None if lax => v,
                    None => {
                        return self.no_shape(
                            SqlState::SqlJsonArrayNotFound,
                            "jsonpath wildcard array accessor can only be applied to an array",
                        );
                    }
                },
                Op::AnyKey => {
                    if let Some(object) = v.container(Shape::Object) {
                        return self.each(object, next, into, lax);
                    }
                    if unwrap && let Some(array) = v.container(Shape::Array) {
                        return self.each(array, at, into, false);
                    }
                    return self.no_shape(
                        SqlState::SqlJsonObjectNotFound,
                        "jsonpath wildcard member accessor can only be applied to an object",
                    );
                }
                Op::Index(from, to) => {
                    let array = v.container(Shape::Array);
                    if let Some(array) = array
                        && let Some(i) = self.constant(from, to).filter(|i| *i < array.len())
                    {
                        // What follows may ask for the `last` of this one.
                        self.size = array.len() as i64;
                        (v, at, unwrap) = (Value::of(array.value(i)), next, lax);
                        continue;
                    }
                    if array.is_none() && !lax {
                        return self.no_shape(
                            SqlState::SqlJsonArrayNotFound,
                            "jsonpath array accessor can only be applied to an array",
                        );
                    }
                    self.size = array.map_or(1, |a| a.len() as i64);
                    let element = |i: i64| match array {
                        Some(a) => Value::of(a.value(i as usize)),
                        None => v,
                    };
                    let (mut some, last) = (false, to - 1);
                    let mut one = None;
                    for (n, range) in (from..to).zip(path.ranges(from, to)) {
                        let (first, end) = self.subscripts(*range, v)?;
                        if n == last && first == end {
                            one = Some(first);
                            break;
                        }
                        for i in first..=end {
                            some = self.item(next, element(i), into.as_deref_mut(), lax)?;
                            if some && into.is_none() {
                                return Ok(true);
                            }
                        }
                    }
                    match one {
                        Some(i) => element(i),
                        None => return Ok(some),
                    }
                }
                Op::Filter(is) => {
                    if unwrap && let Some(array) = v.container(Shape::Array) {
                        return self.each(array, at, into, false);
                    }
                    let around = std::mem::replace(&mut self.current, v);
                    let holds = self.holds(is, v);
                    self.current = around;
                    if holds? != Some(true) {
                        return Ok(false);
                    }
                    v
                }
                Op::Any(first, last) => return self.any_level(v, next, into, (first, last)),
                Op::Null | Op::Bool(_) | Op::Number(..) | Op::String(_) | Op::Last if any => {
                    return Ok(true);
                }
                Op::Null => Value::of(Item::NULL),
                Op::Bool(b) => Value::of(Item::bool(b)),
                Op::Number(tag, s) => Value::of(Item {
                    tag,
                    bytes: path.bytes(s),
                }),
                Op::String(s) => Value::string(path.bytes(s)),
                Op::Last => Value::whole(self.size - 1),
                Op::Variable(name) => {
                    let name = path.bytes(name);
                    let Some(found) = self.vars.and_then(|v| v.get(name)) else {
                        let name = String::from_utf8_lossy(name);
                        return Err(Fault::Raised(ExecError::new(
                            SqlState::UndefinedObject,
                            format!("could not find jsonpath variable \"{name}\""),
                        )));
                    };
                    self.base = (self.vars_at, 1);
                    Value::of(found)
                }
                Op::Arith(op, a, b) => self.arith(op, a, b, v)?,
                Op::Plus(a) | Op::Minus(a) => {
                    return self.signed(matches!(op, Op::Minus(_)), a, v, next, into);
                }
                Op::Method(_) | Op::Decimal(..) | Op::Time(..) => {
                    if unwrap
                        && !op.is_for_arrays()
                        && let Some(array) = v.container(Shape::Array)
                    {
                        return self.each(array, at, into, false);
                    }
                    if op.is_keyvalue() {
                        return self.key_values(v, next, into);
                    }
                    match self.method(op, v)? {
                        Some(v) => v,
                        None => return Ok(false),
                    }
                }
                // The predicates.
                _ => {
                    let holds = self.holds(id, v)?;
                    Value::of(holds.map_or(Item::NULL, Item::bool))
                }
            };
            (at, unwrap) = (next, lax);
        }
        if let Some(into) = into {
            self.kept.push(into, v)?;
        }
        Ok(true)
    }
}

/// Where the bytes of a container end: behind its own trailer, so nowhere
/// that another one does.
fn end(v: Value<'_>) -> usize {
    match v {
        Value::Of(_, bytes) => bytes.as_ptr_range().end.addr(),
        _ => 0,
    }
}
