//! Dates and times of a path: read from strings, and compared.

use super::predicate::{Truth, compare, is};
use super::{Fault, Found, Run, Value};
use crate::error::SqlState::InvalidArgumentForSqlJsonDatetimeFunction as NoTime;
use crate::expr::BinaryOp;
use crate::scalar::fmt::date_std::{Moment, MomentKind, Session};
use crate::scalar::jsonpath::{Id, Method, Op, TimeMethod};
use crate::types::jsonb::{Number, Tag};

impl<'r> Run<'r, '_, '_> {
    fn session(&self) -> Session<'_> {
        Session {
            style: self.env.style,
            now: self.env.now,
            zoned: self.zoned,
        }
    }

    /// `executeDateTimeMethod`
    pub(super) fn time(&mut self, op: Op, v: Value<'r>) -> Found<Value<'r>> {
        let Some(text) = v.text() else {
            return Err(self.fault(NoTime, || {
                let name = op.method_name();
                format!("jsonpath item method .{name}() can only be applied to a string")
            }));
        };
        let (kind, argument) = match op {
            Op::Method(Method::Date) => (Some(MomentKind::Date), None),
            Op::Time(method, argument) => {
                let kind = match method {
                    TimeMethod::Datetime => None,
                    TimeMethod::Time => Some(MomentKind::Time),
                    TimeMethod::TimeTz => Some(MomentKind::TimeTz),
                    TimeMethod::Timestamp => Some(MomentKind::Timestamp),
                    TimeMethod::TimestampTz => Some(MomentKind::TimestampTz),
                };
                (kind, argument)
            }
            op => unreachable!("{op:?} makes no time"),
        };
        let Some(kind) = kind else {
            return self.datetime(text, argument).map(Value::Time);
        };
        let precision = match argument {
            Some(id) => Some(self.precision(op, id)?),
            None => None,
        };
        let moment = match Moment::iso(text) {
            Some(m) => m.to(kind, self.session())?,
            None => None,
        };
        let Some(moment) = moment else {
            return Err(self.no_moment(op.method_name(), text));
        };
        Ok(Value::Time(match precision {
            Some(p) => moment.rounded(p)?,
            None => moment,
        }))
    }

    #[cold]
    fn no_moment(&self, name: &str, text: &[u8]) -> Fault {
        self.fault(NoTime, || {
            let text = String::from_utf8_lossy(text);
            format!("{name} format is not recognized: \"{text}\"")
        })
    }

    /// `.datetime()`, by the template that is its argument.
    fn datetime(&mut self, text: &[u8], template: Option<Id>) -> Found<Moment> {
        let Some(id) = template else {
            return Moment::iso(text).ok_or_else(|| match self.no_moment("datetime", text) {
                Fault::Raised(e) => Fault::Raised(e.with_hint(
                    "Use a datetime template argument to specify the input data format.",
                )),
                hidden => hidden,
            });
        };
        let Op::String(s) = self.path.node(id).op else {
            unreachable!("a template that is no string");
        };
        // A template that is none is an error even where those are hidden.
        let template = self.kept.template(self.path.bytes(s))?;
        Moment::by(template, text).map_err(|e| match self.throws {
            true => Fault::Raised(e),
            false => Fault::Hidden,
        })
    }

    fn precision(&self, op: Op, id: Id) -> Found<i32> {
        let Op::Number(tag, s) = self.path.node(id).op else {
            unreachable!("a precision that is no number");
        };
        let n = Number::unpack(tag, self.path.bytes(s)).to_i64();
        n.and_then(|n| i32::try_from(n).ok()).ok_or_else(|| {
            self.fault(NoTime, || {
                let name = op.method_name();
                format!(
                    "time precision of jsonpath item method .{name}() is out of range for type integer"
                )
            })
        })
    }

    /// `compareItems`
    pub(super) fn compared(&self, op: BinaryOp, a: Value<'r>, b: Value<'r>) -> Found<Truth> {
        Ok(match (a, b) {
            (Value::Time(a), Value::Time(b)) => {
                a.compare(b, self.session())?.map(|order| is(op, order))
            }
            (Value::Time(_), v) | (v, Value::Time(_)) => {
                (v.tag() == Some(Tag::Null)).then_some(op == BinaryOp::Ne)
            }
            _ => compare(op, a, b),
        })
    }
}
