//! Records of documents, by the documents' texts: an array becomes the text that the type's input
//! function reads.

use super::sets::split;
use super::{Eval, Result};
use pscale_exec::expr::Expr;
use pscale_exec::sets::Records;
use pscale_exec::types::array::ArrayRef;
use pscale_exec::types::{Datum, Field, SqlType};
use pscale_exec::{ExecError, SqlState};

/// What Postgres says of a document that has no such records.
fn no_records(r: Records, doc: &str) -> Option<String> {
    let array = doc.starts_with('[');
    let object = doc.starts_with('{');
    Some(match (r.set, r.binary) {
        (true, _) if array => return None,
        (false, _) if object => return None,
        (true, true) => "cannot call jsonb_to_recordset on a non-array".into(),
        (true, false) => {
            let what = if object { "an object" } else { "a scalar" };
            format!("cannot call json_to_recordset on {what}")
        }
        (false, _) => {
            let what = if array { "an array" } else { "a scalar" };
            format!("cannot call populate_composite on {what}")
        }
    })
}

fn wrong(state: SqlState, message: impl Into<String>) -> ExecError {
    ExecError::new(state, message.into())
}

impl Eval<'_, '_> {
    /// Each object as it stands in the document's text; of a key's values the last counts.
    pub(super) fn records(
        &self,
        r: Records,
        args: &[Datum],
        cols: &[Field],
    ) -> Result<Vec<Vec<Datum>>> {
        let text = self.eval(&Expr::Column(0).cast(SqlType::TEXT), args)?;
        let (Datum::Text(text), Datum::Array(names)) = (text, &args[1]) else {
            panic!("no text of {args:?}")
        };
        let text = text.trim();
        if let Some(message) = no_records(r, text) {
            return Err(wrong(SqlState::InvalidParameterValue, message).into());
        }
        let inner = |t: &'_ str| t[1..t.len() - 1].to_owned();
        let objects: Vec<String> = if r.set {
            split(&inner(text)).into_iter().map(Into::into).collect()
        } else {
            vec![text.into()]
        };
        let names: Vec<Datum> = ArrayRef::new(names).expect("an array").datums().collect();
        let mut rows = Vec::new();
        for object in objects {
            if !object.starts_with('{') {
                let b = if r.binary { "b" } else { "" };
                let message =
                    format!("argument of json{b}_to_recordset must be an array of objects");
                return Err(wrong(SqlState::InvalidParameterValue, message).into());
            }
            let members = inner(&object);
            let members = split(&members);
            let mut row = Vec::new();
            for (name, col) in names.iter().zip(cols) {
                let mut found = Datum::Null;
                for pair in members.chunks(2) {
                    if self.unquoted(pair[0])? == *name {
                        found = Datum::Text(pair[1].into());
                    }
                }
                row.push(match found {
                    Datum::Text(t) if &*t != "null" => self.of_json(&t, col.ty)?,
                    _ => Datum::Null,
                });
            }
            rows.push(row);
        }
        Ok(rows)
    }

    /// The text of a string without its quotes, or of anything else.
    fn unquoted(&self, part: &str) -> Result<Datum> {
        self.member_text(SqlType::JSON, part)
    }

    fn of_json(&self, part: &str, ty: SqlType) -> Result<Datum> {
        let array = ty.element().is_some() && !part.starts_with('"');
        let text = if array {
            let mut shape = Vec::new();
            let literal = self.literal(part, 0, &mut shape)?;
            Datum::Text(literal.into())
        } else if ty.same_kind(SqlType::JSON) || ty.same_kind(SqlType::JSONB) {
            Datum::Text(part.into())
        } else {
            self.unquoted(part)?
        };
        let read = Expr::Column(0).cast(SqlType::of(ty.kind));
        let read = if ty.has_length() {
            Expr::AssignCast {
                arg: Box::new(read),
                to: ty,
            }
        } else {
            Expr::Column(0).cast(ty)
        };
        self.eval(&read, &[text])
    }

    /// An array of arrays as Postgres writes it; `shape` gets the length of each dimension.
    fn literal(&self, part: &str, level: usize, shape: &mut Vec<usize>) -> Result<String> {
        if !part.starts_with('[') {
            let e = wrong(SqlState::InvalidTextRepresentation, "expected JSON array");
            return Err(e.into());
        }
        let items = split(&part[1..part.len() - 1]);
        if *shape.get(level).unwrap_or(&items.len()) != items.len() {
            let e = wrong(SqlState::InvalidTextRepresentation, "malformed JSON array");
            return Err(e.into());
        }
        let deeper = match shape.get(level) {
            Some(_) => shape.len() > level + 1,
            None => {
                shape.push(items.len());
                items.first().is_some_and(|i| i.starts_with('['))
            }
        };
        let mut all = Vec::new();
        for item in items {
            all.push(if deeper {
                self.literal(item, level + 1, shape)?
            } else if item == "null" {
                "NULL".into()
            } else if let Datum::Text(t) = self.unquoted(item)? {
                format!("\"{}\"", t.replace('\\', "\\\\").replace('"', "\\\""))
            } else {
                unreachable!("an item has a text")
            });
        }
        Ok(format!("{{{}}}", all.join(",")))
    }
}
