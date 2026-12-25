//! Calls of functions, and the words that some have (`get_func_expr`, `get_func_sql_syntax`).

use pscale_exec::func::quote_ident;

use super::value::untyped;
use super::{Kind, Printer, function, uncast};
use crate::error::SqlResult;
use crate::ir::{ArrayForm, CastKind, Expr, Form, Value};
use crate::pgcat::pg;
use crate::types::{ANY, NAME, Oid};

impl Printer<'_> {
    pub(super) fn call(&mut self, e: &Expr, oid: Oid, args: &[Expr], form: &Form) -> SqlResult<()> {
        match form {
            Form::Keyword(word) => {
                self.push(word);
                return Ok(());
            }
            Form::Collated(name) => {
                let [arg] = args else {
                    return Ok(());
                };
                return self.grouped(|p| {
                    p.part(arg, true, Kind::of(e), true)?;
                    p.push(&format!(" COLLATE {}", quote_ident(name)));
                    Ok(())
                });
            }
            Form::TableOid => return self.column(e).map(|_| ()),
            Form::Subscript => return self.path(args),
            Form::Words if self.words(e, function(oid), args)? => return Ok(()),
            _ => {}
        }
        self.push(&quote_ident(function(oid)));
        self.push("(");
        let p = pg().procs.iter().find(|p| p.oid == oid);
        let any = p.is_some_and(|p| p.variadic == ANY);
        let gathers = p.is_some_and(|p| p.gathers().is_some());
        let declared = p.map_or(args.len(), |p| p.args.len());
        // Loose arguments of one that gathers them are an array by now.
        let every: Vec<usize>;
        let (places, unnamed) = match form {
            Form::Given(places, unnamed) => (&**places, *unnamed),
            _ => {
                every = (0..args.len()).collect();
                (&*every, args.len())
            }
        };
        for (n, &i) in places.iter().enumerate() {
            let Some(e) = args.get(i) else {
                continue;
            };
            if n > 0 {
                self.push(", ");
            }
            if gathers && i + 1 == declared {
                self.push("VARIADIC ");
            }
            if n >= unnamed {
                let name = p.and_then(|p| p.arg_names.get(i)).unwrap_or(&"");
                self.push(&format!("{} => ", quote_ident(name)));
            }
            match e {
                // What a function takes of any type keeps the one it has.
                Expr::Cast { arg, .. } if any && i + 1 >= declared && untyped(e) => {
                    self.expr(arg, true)?;
                }
                _ => self.expr(e, true)?,
            }
        }
        self.push(")");
        Ok(())
    }

    /// `j['a']['b']`, or `n[0]` of a name.
    fn path(&mut self, args: &[Expr]) -> SqlResult<()> {
        let [of, path] = args else {
            return Ok(());
        };
        self.base(of)?;
        if of.ty().oid == NAME {
            self.push("[");
            self.expr(path, false)?;
            self.push("]");
            return Ok(());
        }
        let Expr::Array {
            form: ArrayForm::Build { .. },
            args,
            ..
        } = path
        else {
            return Err(crate::error::SqlError::internal("a path that is no array"));
        };
        for e in args {
            self.push("[");
            self.expr(uncast(e), false)?;
            self.push("]");
        }
        Ok(())
    }

    /// `pieces` of text, each followed by the argument of its number.
    fn pieces(&mut self, args: &[Expr], pieces: &[(&str, usize)], end: &str) -> SqlResult<()> {
        for (text, i) in pieces {
            if let Some(e) = args.get(*i) {
                self.push(text);
                self.expr(e, false)?;
            }
        }
        self.push(end);
        Ok(())
    }

    /// Writes a call of `name` in its words, unless it has none.
    fn words(&mut self, e: &Expr, name: &str, args: &[Expr]) -> SqlResult<bool> {
        let of = Kind::of(e);
        match (name, args) {
            ("timezone", [zone, time]) => {
                self.push("(");
                self.part(time, false, of, true)?;
                self.push(" AT TIME ZONE ");
                self.part(zone, false, of, true)?;
                self.push(")");
            }
            ("timezone", [time]) => {
                self.push("(");
                self.part(time, false, of, true)?;
                self.push(" AT LOCAL)");
            }
            ("overlaps", _) => {
                let pieces = [("((", 0), (", ", 1), (") OVERLAPS (", 2), (", ", 3)];
                self.pieces(args, &pieces, "))")?;
            }
            ("extract", [field, from]) => {
                self.push(&format!("EXTRACT({} FROM ", quote_ident(word(field))));
                self.expr(from, false)?;
                self.push(")");
            }
            ("is_normalized", [text, form @ ..]) => {
                self.push("(");
                self.part(text, false, of, true)?;
                self.push(" IS");
                // The form that is not given is a default.
                if let [form] = form
                    && !is_default(form)
                {
                    self.push(&format!(" {}", word(form)));
                }
                self.push(" NORMALIZED)");
            }
            ("normalize", [text, form @ ..]) => {
                self.push("NORMALIZE(");
                self.expr(text, false)?;
                if let [form] = form
                    && !is_default(form)
                {
                    self.push(&format!(", {}", word(form)));
                }
                self.push(")");
            }
            ("overlay", _) => {
                let pieces = [
                    ("OVERLAY(", 0),
                    (" PLACING ", 1),
                    (" FROM ", 2),
                    (" FOR ", 3),
                ];
                self.pieces(args, &pieces, ")")?;
            }
            ("position", _) => self.pieces(args, &[("POSITION((", 1), (") IN (", 0)], "))")?,
            ("substring", [_, from, ..]) => {
                let pieces = match from.ty().oid == crate::types::INT4 {
                    true => [("SUBSTRING(", 0), (" FROM ", 1), (" FOR ", 2)],
                    false if args.len() == 3 => {
                        [("SUBSTRING(", 0), (" SIMILAR ", 1), (" ESCAPE ", 2)]
                    }
                    // Of a pattern it has none.
                    false => return Ok(false),
                };
                self.pieces(args, &pieces, ")")?;
            }
            ("btrim" | "ltrim" | "rtrim", _) => {
                self.push(match name {
                    "btrim" => "TRIM(BOTH",
                    "ltrim" => "TRIM(LEADING",
                    _ => "TRIM(TRAILING",
                });
                self.pieces(args, &[(" ", 1), (" FROM ", 0)], ")")?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

/// A default's text has no place in the statement's.
fn is_default(e: &Expr) -> bool {
    match e {
        Expr::Const { value, slot, .. } => slot.is_none() && matches!(value, Value::Str(_)),
        Expr::Cast {
            arg,
            kind: CastKind::Io,
            form: Form::Plain,
            ..
        } => is_default(arg),
        _ => false,
    }
}

/// The text of a word that is an argument.
fn word(e: &Expr) -> &str {
    match super::value::literal(e) {
        Some(Value::Str(s)) => s,
        _ => "",
    }
}
