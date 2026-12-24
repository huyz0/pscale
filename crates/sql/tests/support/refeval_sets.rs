//! Functions that give rows: every set is computed whole, one element after another.

use super::{Eval, Result, same, truthy};
use pscale_exec::arrays::{ArrayFunc, ArrayOp};
use pscale_exec::expr::{BinaryOp, Expr};
use pscale_exec::func::Func;
use pscale_exec::plan::{PhysicalPlan as P, SetCall};
use pscale_exec::sets::{Members, Part, Records, SetFunc};
use pscale_exec::types::array::ArrayRef;
use pscale_exec::types::{Datum, Numeric, SqlType, TypeKind};

const TEXTS: SqlType = SqlType::of(TypeKind::Text.array().unwrap());

/// Whether `a` comes after `b`.
fn after(a: &Datum, b: &Datum) -> bool {
    pscale_exec::scalar::ops::cmp(a, b).is_gt()
}

/// The step a series of `kind` takes when none is given.
fn one(kind: TypeKind) -> Datum {
    match kind {
        TypeKind::Int4 => Datum::Int4(1),
        TypeKind::Int8 => Datum::Int8(1),
        _ => Datum::Numeric(Numeric::from_i64(1)),
    }
}

/// What Postgres says of a document that has no such members.
fn no_members(m: Members, doc: &str) -> String {
    let scalar = !doc.starts_with(['{', '[']);
    let text = if m.text { "_text" } else { "" };
    match (m.part, m.binary) {
        (Part::Pairs, true) => format!("cannot call jsonb_each{text} on a non-object"),
        (Part::Pairs, false) if scalar => "cannot deconstruct a scalar".into(),
        (Part::Pairs, false) => "cannot deconstruct an array as an object".into(),
        (Part::Elements, true) if scalar => "cannot extract elements from a scalar".into(),
        (Part::Elements, true) => "cannot extract elements from an object".into(),
        (Part::Elements, false) => {
            let what = if scalar { "scalar" } else { "non-array" };
            format!("cannot call json_array_elements{text} on a {what}")
        }
        (Part::Keys, binary) => {
            let b = if binary { "b" } else { "" };
            let what = if scalar { "a scalar" } else { "an array" };
            format!("cannot call json{b}_object_keys on {what}")
        }
    }
}

/// The parts of a text between the commas and the colons that are in no string and no container.
pub(super) fn split(text: &str) -> Vec<&str> {
    let (mut parts, mut from) = (Vec::new(), 0);
    let (mut depth, mut quoted, mut escaped) = (0, false, false);
    for (i, c) in text.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => quoted = !quoted,
            _ if quoted => {}
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            ',' | ':' if depth == 0 => {
                parts.push(text[from..i].trim());
                from = i + 1;
            }
            _ => {}
        }
    }
    parts.push(text[from..].trim());
    parts.retain(|p| !p.is_empty());
    parts
}

impl Eval<'_, '_> {
    pub(super) fn expand(&mut self, p: &P) -> Result<Vec<Vec<Datum>>> {
        let P::Expand {
            input,
            carry,
            sets,
            ordinality,
            outer,
            on,
        } = p
        else {
            unreachable!("only for functions that give rows")
        };
        let mut out = Vec::new();
        for r in self.node(input)? {
            let kept: Vec<Datum> = carry.iter().map(|&c| r[c].clone()).collect();
            let sets: Vec<(usize, Vec<Vec<Datum>>)> = sets
                .iter()
                .map(|s| Ok((s.cols.len(), self.set(s, &r)?)))
                .collect::<Result<_>>()?;
            let longest = sets.iter().map(|(_, s)| s.len()).max().unwrap_or(0);
            let width: usize = sets.iter().map(|(w, _)| w).sum();
            let mut hit = false;
            for i in 0..longest {
                let mut row = kept.clone();
                for (width, set) in &sets {
                    let nulls = vec![Datum::Null; *width];
                    row.extend(set.get(i).unwrap_or(&nulls).iter().cloned());
                }
                if ordinality.is_some() {
                    row.push(Datum::Int8(i as i64 + 1));
                }
                if self.keep(on.as_ref(), &row)? {
                    hit = true;
                    out.push(row);
                }
            }
            if *outer && !hit {
                let mut row = kept;
                let nulls = width + usize::from(ordinality.is_some());
                row.extend(vec![Datum::Null; nulls]);
                out.push(row);
            }
        }
        Ok(out)
    }

    fn set(&self, call: &SetCall, row: &[Datum]) -> Result<Vec<Vec<Datum>>> {
        let args: Vec<Datum> = call
            .args
            .iter()
            .map(|a| self.eval(a, row))
            .collect::<Result<_>>()?;
        if call.func == SetFunc::Row {
            return Ok(vec![args]);
        }
        if args.iter().any(Datum::is_null) {
            // A record of no document is one of nulls.
            if let SetFunc::Records(Records { set: false, .. }) = call.func {
                return Ok(vec![vec![Datum::Null; call.cols.len()]]);
            }
            return Ok(Vec::new());
        }
        let items = match call.func {
            SetFunc::Series(kind) => self.series(kind, &args)?,
            SetFunc::Unnest => match &args[0] {
                Datum::Array(b) => ArrayRef::new(b).expect("an array").datums().collect(),
                other => panic!("unnest of {other:?}"),
            },
            SetFunc::Matches => self.matches(&args)?,
            SetFunc::Split => {
                let split = self.array(2765 + args.len() as u32, &args);
                split.map_err(|mut e| {
                    e.message = e.message.replace("_to_array()", "_to_table()");
                    e
                })?
            }
            SetFunc::Subscripts => {
                let (Datum::Array(b), Datum::Int4(dim)) = (&args[0], &args[1]) else {
                    panic!("subscripts of {args:?}")
                };
                let array = ArrayRef::new(b).expect("an array");
                let dim = usize::try_from(*dim - 1).ok().and_then(|d| array.dim(d));
                let mut all: Vec<Datum> = dim
                    .map(|d| (d.lower..=d.upper()).map(Datum::Int4).collect())
                    .unwrap_or_default();
                if args.get(2).is_some_and(truthy) {
                    all.reverse();
                }
                all
            }
            SetFunc::PathQuery { zoned } => {
                // The elements of what `jsonb_path_query_array` gives.
                let all = self.call(if zoned { 1180 } else { 4007 }, &args)?;
                let element = |i| self.call(3215, &[all.clone(), Datum::Int4(i)]);
                let each = (0..).map(element);
                each.take_while(|d| !matches!(d, Ok(Datum::Null)))
                    .collect::<Result<_>>()?
            }
            SetFunc::Members(m) => return self.members(m, &args[0]),
            SetFunc::Records(r) => return self.records(r, &args, &call.cols),
            SetFunc::Search(s) => return self.search(s, &args),
            other => {
                let e = pscale_exec::ExecError::unsupported(format!("{other:?} by reference"));
                return Err(e.into());
            }
        };
        Ok(items.into_iter().map(|d| vec![d]).collect())
    }

    /// Each member as it stands in the document's text, read as a document of its own.
    fn members(&self, m: Members, doc: &Datum) -> Result<Vec<Vec<Datum>>> {
        let cast = |d: Datum, ty| self.eval(&Expr::Column(0).cast(ty), &[d]);
        let Datum::Text(text) = cast(doc.clone(), SqlType::TEXT)? else {
            panic!("no text of {doc:?}")
        };
        let text = text.trim();
        let open = if m.part == Part::Elements { '[' } else { '{' };
        if !text.starts_with(open) {
            let state = pscale_exec::SqlState::InvalidParameterValue;
            return Err(pscale_exec::ExecError::new(state, no_members(m, text)).into());
        }
        let own = if m.binary {
            SqlType::JSONB
        } else {
            SqlType::JSON
        };
        let read = |part: &str, as_text: bool| {
            if as_text {
                return self.member_text(own, part);
            }
            cast(Datum::Text(part.into()), own)
        };
        let mut rows = Vec::new();
        let mut key = None;
        for part in split(&text[1..text.len() - 1]) {
            if m.part != Part::Elements && key.is_none() {
                key = Some(read(part, true)?);
                continue;
            }
            rows.push(match m.part {
                Part::Elements => vec![read(part, m.text)?],
                Part::Keys => vec![key.take().expect("read before")],
                Part::Pairs => vec![key.take().expect("read before"), read(part, m.text)?],
            });
        }
        Ok(rows)
    }

    /// The text of a document of type `ty`: a string without its quotes.
    pub(super) fn member_text(&self, ty: SqlType, doc: &str) -> Result<Datum> {
        let none = Expr::Array {
            op: ArrayOp::Build { nested: false },
            args: Vec::new(),
            ty: TEXTS,
        };
        // Of a path of no steps: json_extract_path_text, jsonb_extract_path_text.
        let oid = if ty == SqlType::JSON { 3953 } else { 3940 };
        let call = Expr::Array {
            op: ArrayOp::Call(ArrayFunc::by_oid(oid).expect("it is there")),
            args: vec![Expr::Column(0).cast(ty), none],
            ty: SqlType::TEXT,
        };
        self.eval(&call, &[Datum::Text(doc.into())])
    }

    fn call(&self, oid: u32, args: &[Datum]) -> Result<Datum> {
        let call = Expr::Func {
            func: Func::by_oid(oid).expect("it is there"),
            args: (0..args.len()).map(Expr::Column).collect(),
        };
        self.eval(&call, args)
    }

    /// The elements that the function `oid`, which gives a `text[]`, gives.
    fn array(&self, oid: u32, args: &[Datum]) -> Result<Vec<Datum>> {
        let call = Expr::Array {
            op: ArrayOp::Call(ArrayFunc::by_oid(oid).expect("it is there")),
            args: (0..args.len()).map(Expr::Column).collect(),
            ty: TEXTS,
        };
        Ok(match self.eval(&call, args)? {
            Datum::Array(b) => ArrayRef::new(&b).expect("an array").datums().collect(),
            _ => Vec::new(),
        })
    }

    /// Each match by its number, and each group of it by its own.
    fn matches(&self, args: &[Datum]) -> Result<Vec<Datum>> {
        let options = args.get(2).and_then(Datum::bytes).unwrap_or_default();
        let options = String::from_utf8_lossy(options);
        let (all, once) = (options.contains('g'), options.replace('g', ""));
        let mut first = args.to_vec();
        first.resize(3, Datum::Null);
        first[2] = Datum::Text(once.into());
        let groups = self.array(3397, &first)?.len() as i32;
        let [s, p, once] = &first[..] else {
            unreachable!("made of three")
        };
        let mut out = Vec::new();
        if groups == 0 {
            return Ok(out);
        }
        let int = |n| Expr::lit(Datum::Int4(n));
        let call = |oid: u32, more: Vec<Expr>| {
            let args = [Expr::Column(0), Expr::Column(1), int(1)];
            Expr::Func {
                func: Func::by_oid(oid).expect("it is there"),
                args: args.into_iter().chain(more).collect(),
            }
        };
        let row = [s.clone(), p.clone(), once.clone()];
        let Datum::Int4(count) = self.eval(&call(6256, vec![Expr::Column(2)]), &row)? else {
            panic!("no count of {args:?}")
        };
        for n in 1..=if all { count } else { 1 } {
            let group = |g| call(6269, vec![int(n), Expr::Column(2), int(g)]);
            let array = Expr::Array {
                op: ArrayOp::Build { nested: false },
                args: (1..=groups).map(group).collect(),
                ty: TEXTS,
            };
            out.push(self.eval(&array, &row)?);
        }
        Ok(out)
    }

    /// By adding the step until the end is passed, or the next value has no room in its type.
    fn series(&self, kind: TypeKind, args: &[Datum]) -> Result<Vec<Datum>> {
        let step = args.get(2).cloned().unwrap_or_else(|| one(kind));
        let next = |at: &Datum, step: &Datum| {
            // timestamp_pl_interval, timestamptz_pl_interval and date_add with a zone.
            let oid = match (kind, args.get(3)) {
                (TypeKind::Timestamp, _) => 2032,
                (TypeKind::TimestampTz, None) => 1189,
                (TypeKind::TimestampTz, _) => 6222,
                _ => {
                    let sum = Expr::Column(0).binary(BinaryOp::Add, Expr::Column(1));
                    return self.eval(&sum, &[at.clone(), step.clone()]);
                }
            };
            let mut all = vec![at.clone(), step.clone()];
            all.extend(args.get(3).cloned());
            Ok(Func::by_oid(oid)
                .expect("it is there")
                .call(&all, &self.env)?)
        };
        let start = &args[0];
        let refuse = |message: String| {
            let state = pscale_exec::SqlState::InvalidParameterValue;
            Err(pscale_exec::ExecError::new(state, message).into())
        };
        if matches!(&step, Datum::Interval(v) if !v.is_finite()) {
            return refuse("step size cannot be infinite".into());
        }
        // No step by its length, though it may move a date.
        if matches!(&step, Datum::Interval(v) if v.span() == 0) {
            return refuse("step size cannot equal zero".into());
        }
        let numbers = [
            (start, "start value"),
            (&args[1], "stop value"),
            (&step, "step size"),
        ];
        for (v, name) in numbers {
            if let Datum::Numeric(v) = v
                && v.is_special()
            {
                let what = if v.is_nan() { "NaN" } else { "infinity" };
                return refuse(format!("{name} cannot be {what}"));
            }
        }
        let moved = next(start, &step);
        let down = match &moved {
            Ok(m) if same(std::slice::from_ref(m), std::slice::from_ref(start)) => {
                let e = pscale_exec::ExecError::new(
                    pscale_exec::SqlState::InvalidParameterValue,
                    "step size cannot equal zero",
                );
                return Err(e.into());
            }
            Ok(m) => after(start, m),
            Err(_) => false,
        };
        let (mut out, mut at) = (Vec::new(), start.clone());
        while !(if down {
            after(&args[1], &at)
        } else {
            after(&at, &args[1])
        }) {
            let following = next(&at, &step);
            out.push(at);
            match following {
                Ok(v) => at = v,
                Err(_) if matches!(kind, TypeKind::Int4 | TypeKind::Int8) => break,
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }
}
