//! What a path computes: arithmetic and methods.

use super::direct::Direct;
use super::{Fault, Found, Into, Run, Seq, Value, end};
use crate::error::{Result, SqlState};
use crate::expr::BinaryOp;
use crate::func::numeric::whole;
use crate::scalar::fmt::date_std::Moment;
use crate::scalar::jsonpath::{Id, Method, Op, symbol};
use crate::scalar::numeric;
use crate::scalar::text::{bool_word, parse_float8, parse_int};
use crate::types::jsonb::number::{normal_text, read};
use crate::types::jsonb::{Item, JsonbRef, Number, Shape, Tag, build};
use crate::types::{Numeric, TypeKind};

impl Op {
    /// Whether an array is what the method is for, not its elements.
    pub(super) fn is_for_arrays(self) -> bool {
        matches!(self, Op::Method(Method::Type | Method::Size))
    }

    pub(super) fn is_keyvalue(self) -> bool {
        matches!(self, Op::Method(Method::KeyValue))
    }

    pub(super) fn method_name(self) -> &'static str {
        match self {
            Op::Method(m) => m.name(),
            Op::Time(m, _) => m.name(),
            _ => "decimal",
        }
    }
}

/// About what each value that is made takes beside its bytes.
const BESIDE: usize = 64;

/// A number as text.
fn printed(n: Number<'_>) -> Vec<u8> {
    let mut text = Vec::with_capacity(n.printed().min(64));
    n.print(&mut text);
    text
}

/// `n` with `scale` digits behind the point, or rounded that far before it;
/// `None` where it then has more digits than `precision`
/// (`apply_typmod`).
fn rounded(n: Numeric, precision: i32, scale: i32) -> Result<Option<Numeric>> {
    let (kept, unit) = match u16::try_from(scale) {
        Ok(scale) => (numeric::rescale(n, scale)?, 1),
        Err(_) => match numeric::pow10(scale.unsigned_abs()) {
            Ok(unit) => (numeric::rounded_to(n, unit)?, unit),
            Err(_) => return Ok(Some(Numeric::from_i64(0))),
        },
    };
    // Any mantissa has fewer digits than 39.
    let fits = numeric::pow10(precision.unsigned_abs())
        .map_or(true, |most| (kept.mantissa / unit).abs() < most);
    Ok(fits.then_some(kept))
}

fn shown(text: &[u8]) -> String {
    String::from_utf8_lossy(text).into_owned()
}

impl<'r> Run<'r, '_, '_> {
    /// `a op b`, each of which has to be one number
    /// (`executeBinaryArithmExpr`).
    pub(super) fn arith(&mut self, op: BinaryOp, a: Id, b: Id, v: Value<'r>) -> Found<Value<'r>> {
        let (a, b) = (self.single(a, v)?, self.single(b, v)?);
        let not_one = |run: &Self, side: &str| {
            run.fault(SqlState::SingletonSqlJsonItemRequired, || {
                let op = symbol(op);
                format!("{side} operand of jsonpath operator {op} is not a single numeric value")
            })
        };
        let a = a.ok_or_else(|| not_one(self, "left"))?;
        let b = b.ok_or_else(|| not_one(self, "right"))?;
        let (a, b) = (a.numeric()?, b.numeric()?);
        let result = match op {
            BinaryOp::Add => numeric::add(a, b),
            BinaryOp::Sub => numeric::sub(a, b),
            BinaryOp::Mul => numeric::mul(a, b),
            BinaryOp::Div => numeric::div(a, b),
            _ => numeric::rem(a, b),
        };
        match result {
            Ok(n) => Ok(Value::num(n)),
            // One with more digits than ours is no error in Postgres, so it
            // is not hidden.
            Err(e) if e.state == SqlState::DivisionByZero && !self.throws => Err(Fault::Hidden),
            Err(e) => Err(e.into()),
        }
    }

    /// The number that an operand is, if it is one.
    fn single(&mut self, id: Id, v: Value<'r>) -> Found<Option<Number<'r>>> {
        if let Direct::One(one) = self.direct(id, v)
            && let Some(number) = one.number()
        {
            return Ok(Some(number));
        }
        let mut seq = Seq::default();
        let done = self.operand(id, v, true, &mut seq);
        let number = seq.single().and_then(Value::number);
        self.kept.give(seq);
        done.map(|()| number)
    }

    /// Goes on with each number of an operand, or that below zero
    /// (`executeUnaryArithmExpr`).
    pub(super) fn signed(
        &mut self,
        minus: bool,
        a: Id,
        v: Value<'r>,
        next: Option<Id>,
        mut into: Into<'_, 'r>,
    ) -> Found<bool> {
        let mut seq = Seq::default();
        let mut result = self.operand(a, v, true, &mut seq).map(|()| false);
        let any = next.is_none() && into.is_none();
        if result.is_ok() {
            for v in seq.values() {
                result = match v.number() {
                    Some(_) if any => Ok(true),
                    None if any => continue,
                    Some(n) => self
                        .with_sign(minus, n)
                        .and_then(|v| self.item(next, v, into.as_deref_mut(), self.path.lax)),
                    None => Err(self.fault(SqlState::SqlJsonNumberNotFound, || {
                        let op = if minus { "-" } else { "+" };
                        format!("operand of unary jsonpath operator {op} is not a numeric value")
                    })),
                };
                match &result {
                    Ok(some) if !(*some && into.is_none()) => {}
                    _ => break,
                }
            }
        }
        self.kept.give(seq);
        result
    }

    fn with_sign(&mut self, minus: bool, n: Number<'r>) -> Found<Value<'r>> {
        match n {
            Number::Small(n) if minus => Ok(Value::num(Numeric {
                mantissa: -n.mantissa,
                ..n
            })),
            Number::Small(n) => Ok(Value::num(n)),
            Number::Big(_) => {
                let text = printed(n);
                match text.strip_prefix(b"-") {
                    Some(text) if minus => self.read(text),
                    None if minus => self.read(&[b"-", &text[..]].concat()),
                    _ => self.read(&text),
                }
            }
        }
    }

    /// The number that `text` writes in JSON's syntax.
    fn read(&mut self, text: &[u8]) -> Found<Value<'r>> {
        let mut bytes = Vec::new();
        let tag = read(text, &mut bytes)?;
        let bytes = self.keep(&bytes)?;
        Ok(Value::of(Item { tag, bytes }))
    }

    /// Keeps what was made until the call is over.
    fn keep(&mut self, bytes: &[u8]) -> Result<&'r [u8]> {
        self.kept.count(bytes.len() + BESIDE)?;
        let (kept, next) = self.made.keep(bytes);
        self.made = next;
        Ok(kept)
    }

    /// What a method makes of `v`, or `None` for nothing.
    pub(super) fn method(&mut self, op: Op, v: Value<'r>) -> Found<Option<Value<'r>>> {
        let method = match op {
            Op::Method(m) => m,
            Op::Decimal(p, s) => return self.decimal(op, v, p, s).map(Some),
            _ => return self.time(op, v).map(Some),
        };
        Ok(Some(match method {
            Method::Type => Value::string(v.type_name().as_bytes()),
            Method::Size => match v.container(Shape::Array) {
                Some(array) => Value::whole(array.len() as i64),
                None if self.path.lax => Value::whole(1),
                None => {
                    self.no_shape(
                        SqlState::SqlJsonArrayNotFound,
                        "jsonpath item method .size() can only be applied to an array",
                    )?;
                    return Ok(None);
                }
            },
            Method::Abs | Method::Floor | Method::Ceiling => {
                let Some(n) = v.number() else {
                    return Err(self.not_for(op, "numeric value"));
                };
                match (method, n) {
                    (Method::Abs, n) if n.is_negative() => self.with_sign(true, n)?,
                    (Method::Abs, _) => v,
                    (Method::Floor, n) => Value::num(whole(n.numeric()?, -1)),
                    (_, n) => Value::num(whole(n.numeric()?, 1)),
                }
            }
            Method::Double => self.double(op, v)?,
            Method::Bigint => self.integer(op, v, TypeKind::Int8)?,
            Method::Integer => self.integer(op, v, TypeKind::Int4)?,
            Method::Boolean => self.boolean(op, v)?,
            Method::Number => self.number(op, v)?,
            Method::String => match (v.tag(), v.number()) {
                (Some(Tag::String), _) => v,
                (Some(Tag::True), _) => Value::string(b"true"),
                (Some(Tag::False), _) => Value::string(b"false"),
                (_, Some(n)) => Value::string(self.keep(&printed(n))?),
                _ if let Value::Time(m) = v => {
                    let mut text = Vec::with_capacity(Moment::WIDEST);
                    m.print(&mut text);
                    Value::string(self.keep(&text)?)
                }
                _ => {
                    return Err(self.not_for(op, "boolean, string, numeric, or datetime value"));
                }
            },
            Method::Date => self.time(op, v)?,
            Method::KeyValue => unreachable!("it gives more than a value"),
        }))
    }

    #[cold]
    fn not_for(&self, op: Op, what: &str) -> Fault {
        self.fault(SqlState::NonNumericSqlJsonItem, || {
            let name = op.method_name();
            format!("jsonpath item method .{name}() can only be applied to a {what}")
        })
    }

    #[cold]
    fn no_value(&self, op: Op, text: &[u8], kind: &str) -> Fault {
        self.fault(SqlState::NonNumericSqlJsonItem, || {
            let (name, text) = (op.method_name(), shown(text));
            format!(
                "argument \"{text}\" of jsonpath item method .{name}() is invalid for type {kind}"
            )
        })
    }

    #[cold]
    fn not_finite(&self, op: Op) -> Fault {
        self.fault(SqlState::NonNumericSqlJsonItem, || {
            let name = op.method_name();
            format!("NaN or Infinity is not allowed for jsonpath item method .{name}()")
        })
    }

    fn double(&mut self, op: Op, v: Value<'r>) -> Found<Value<'r>> {
        let text = match v.number() {
            // One that every `double precision` is near to, or zero.
            Some(Number::Small(n)) if n.scale < 300 => return Ok(v),
            Some(n) => printed(n),
            None => match v.text() {
                Some(text) => text.to_vec(),
                None => return Err(self.not_for(op, "string or numeric value")),
            },
        };
        let Ok(value) = parse_float8(&String::from_utf8_lossy(&text)) else {
            return Err(self.no_value(op, &text, "double precision"));
        };
        if !value.is_finite() {
            return Err(self.not_finite(op));
        }
        if v.number().is_some() {
            return Ok(v);
        }
        match numeric::from_f64(value) {
            Ok(n) => Ok(Value::num(n)),
            // Its fifteen digits, and zeros that ours has no room for.
            Err(_) => {
                let text = format!("{value:.14e}");
                let (digits, exponent) = text.split_once('e').unwrap_or((&text, "0"));
                let digits = digits.trim_end_matches('0').trim_end_matches('.');
                self.read(format!("{digits}e{exponent}").as_bytes())
            }
        }
    }

    fn integer(&mut self, op: Op, v: Value<'r>, kind: TypeKind) -> Found<Value<'r>> {
        let name = if kind == TypeKind::Int4 {
            "integer"
        } else {
            "bigint"
        };
        let fits = |i: &i64| kind != TypeKind::Int4 || i32::try_from(*i).is_ok();
        if let Some(n) = v.number() {
            let whole = n.to_i64().filter(fits);
            return match whole {
                Some(i) => Ok(Value::whole(i)),
                None => Err(self.no_value(op, &printed(n), name)),
            };
        }
        let Some(text) = v.text() else {
            return Err(self.not_for(op, "string or numeric value"));
        };
        match parse_int(&String::from_utf8_lossy(text), kind) {
            Ok(i) => Ok(Value::whole(i)),
            Err(_) => Err(self.no_value(op, text, name)),
        }
    }

    fn boolean(&mut self, op: Op, v: Value<'r>) -> Found<Value<'r>> {
        let holds = if let Some(n) = v.number() {
            // As `integer` reads what the number prints as.
            let text = printed(n);
            let read = parse_int(&String::from_utf8_lossy(&text), TypeKind::Int4);
            let Ok(i) = read else {
                return Err(self.no_value(op, &text, "boolean"));
            };
            i != 0
        } else {
            match (v.tag(), v.text()) {
                (Some(Tag::True | Tag::False), _) => return Ok(v),
                (_, Some(text)) => match bool_word(&String::from_utf8_lossy(text)) {
                    Some(holds) => holds,
                    None => return Err(self.no_value(op, text, "boolean")),
                },
                _ => return Err(self.not_for(op, "boolean, string, or numeric value")),
            }
        };
        Ok(Value::of(Item::bool(holds)))
    }

    /// The number `v` is or writes.
    fn number(&mut self, op: Op, v: Value<'r>) -> Found<Value<'r>> {
        if v.number().is_some() {
            return Ok(v);
        }
        let Some(text) = v.text() else {
            return Err(self.not_for(op, "string or numeric value"));
        };
        match numeric::parse(&String::from_utf8_lossy(text)) {
            Ok(n) if n.is_special() => Err(self.not_finite(op)),
            Ok(n) => Ok(Value::num(n)),
            // Maybe it only has more digits than ours.
            Err(e) if e.state == SqlState::NumericValueOutOfRange => match normal_text(text) {
                Some(text) => match self.read(&text) {
                    Err(Fault::Raised(e)) if e.state == SqlState::NumericValueOutOfRange => {
                        Err(self.no_value(op, v.text().unwrap_or_default(), "numeric"))
                    }
                    read => read,
                },
                None => Err(self.no_value(op, text, "numeric")),
            },
            Err(_) => Err(self.no_value(op, text, "numeric")),
        }
    }

    fn decimal(
        &mut self,
        op: Op,
        v: Value<'r>,
        precision: Option<Id>,
        scale: Option<Id>,
    ) -> Found<Value<'r>> {
        let number = self.number(op, v)?;
        let Some(precision) = precision else {
            return Ok(number);
        };
        let argument = |id: Option<Id>, what: &str| {
            let Some(id) = id else { return Ok(0) };
            let Op::Number(tag, s) = self.path.node(id).op else {
                unreachable!("an argument that is no number");
            };
            let n = Number::unpack(tag, self.path.bytes(s)).to_i64();
            n.and_then(|n| i32::try_from(n).ok()).ok_or_else(|| {
                self.fault(SqlState::NonNumericSqlJsonItem, || {
                    format!(
                        "{what} of jsonpath item method .decimal() is out of range for type integer"
                    )
                })
            })
        };
        let precision = argument(Some(precision), "precision")?;
        let scale = argument(scale, "scale")?;
        if !(1..=1_000).contains(&precision) {
            return Err(self.fault(SqlState::InvalidParameterValue, || {
                format!("NUMERIC precision {precision} must be between 1 and 1000")
            }));
        }
        if !(-1_000..=1_000).contains(&scale) {
            return Err(self.fault(SqlState::InvalidParameterValue, || {
                format!("NUMERIC scale {scale} must be between -1000 and 1000")
            }));
        }
        let Some(n) = number.number() else {
            return Ok(number);
        };
        match rounded(n.numeric()?, precision, scale)? {
            Some(n) => Ok(Value::num(n)),
            None => {
                let text = v.text().map_or_else(|| printed(n), <[u8]>::to_vec);
                Err(self.no_value(op, &text, "numeric"))
            }
        }
    }

    /// `keyvalue()`: an object for each pair, with a number of the object
    /// the pair is of (`executeKeyValueMethod`).
    pub(super) fn key_values(
        &mut self,
        v: Value<'r>,
        next: Option<Id>,
        mut into: Into<'_, 'r>,
    ) -> Found<bool> {
        const BASE: i64 = 10_000_000_000;
        let Some(object) = v.container(Shape::Object) else {
            return Err(self.fault(SqlState::SqlJsonObjectNotFound, || {
                "jsonpath item method .keyvalue() can only be applied to an object".into()
            }));
        };
        if next.is_none() && into.is_none() {
            return Ok(object.len() > 0);
        }
        // Postgres's differ where the object is not the whole document, as
        // its documents are laid out in another way.
        let id = (self.base.0 as i64).wrapping_sub(end(v) as i64);
        let id = id.wrapping_add(self.base.1.wrapping_mul(BASE));
        let mut some = false;
        for i in 0..object.len() {
            let pair = self.pair(&object, i, id)?;
            let base = self.base;
            self.base = (pair.as_ptr_range().end.addr(), self.next_base);
            self.next_base += 1;
            let pair = Value::of(Item::nested(pair));
            let done = self.item(next, pair, into.as_deref_mut(), self.path.lax);
            self.base = base;
            some = done?;
            if some && into.is_none() {
                break;
            }
        }
        Ok(some)
    }

    fn pair(&mut self, object: &JsonbRef<'r>, i: usize, id: i64) -> Result<&'r [u8]> {
        let work = &mut self.kept.work;
        work.clear();
        build(work, |to| {
            to.begin(Shape::Object)?;
            to.item(Item::string(b"key"))?;
            to.item(Item::string(object.key(i)))?;
            to.item(Item::string(b"value"))?;
            to.item(object.value(i))?;
            to.item(Item::string(b"id"))?;
            to.whole(id)?;
            to.end();
            Ok(())
        })?;
        let bytes = self.kept.work.len();
        self.kept.count(bytes + BESIDE)?;
        let (kept, next) = self.made.keep(self.kept.work.written());
        self.made = next;
        Ok(kept)
    }
}
