//! `pg_get_function_arguments` and `pg_get_function_result`.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use pscale_exec::func::quote_ident;

use super::{Texts, recorded};
use crate::files;
use crate::names::Path;
use crate::tsv::{Row, unescape};

/// The rows of `pg_proc` by their numbers.
fn functions() -> &'static BTreeMap<u32, Row> {
    static ALL: OnceLock<BTreeMap<u32, Row>> = OnceLock::new();
    ALL.get_or_init(|| {
        let (f, rows) = files::rows("pg_proc");
        let oid = f.column("oid");
        rows.map(|r| (r.number(oid), r)).collect()
    })
}

/// Of an ordered-set aggregate, how many of its arguments stand before `ORDER BY`.
fn direct_arguments(oid: u32) -> Option<usize> {
    let (f, mut rows) = files::rows("pg_aggregate");
    let [at, kind, direct] = ["aggfnoid", "aggkind", "aggnumdirectargs"].map(|c| f.column(c));
    // `aggfnoid` is a `regproc`, recorded as its number.
    let row = rows.find(|r| r.number(at) == oid)?;
    (row.text(kind) != "n").then(|| row.number(direct) as usize)
}

/// The elements of an array that `COPY` wrote; none of null. No name has a comma or a quote.
fn elements(s: &'static str) -> Vec<String> {
    let s = unescape(s).unwrap_or_default();
    let inside = s.trim_start_matches('{').trim_end_matches('}');
    let each = inside.split(',').filter(|_| !inside.is_empty());
    each.map(|s| s.trim_matches('"').to_string()).collect()
}

pub(super) struct Function {
    row: Row,
    pub(super) oid: u32,
    types: Vec<u32>,
    modes: Vec<String>,
    names: Vec<String>,
}

pub(super) fn function(oid: u32) -> Option<Function> {
    let row = *functions().get(&oid)?;
    let f = files::rows("pg_proc").0;
    let list = |name| elements(row.text(f.column(name)));
    let all: Vec<u32> = list("proallargtypes")
        .iter()
        .flat_map(|s| s.parse())
        .collect();
    let inputs = || {
        let inputs = row.text(f.column("proargtypes")).split(' ');
        inputs.flat_map(str::parse).collect()
    };
    Some(Function {
        row,
        oid,
        types: if all.is_empty() { inputs() } else { all },
        modes: list("proargmodes"),
        names: list("proargnames"),
    })
}

impl Function {
    pub(super) fn number(&self, column: &str) -> u32 {
        self.row.number(files::rows("pg_proc").0.column(column))
    }

    pub(super) fn text(&self, column: &str) -> &'static str {
        self.row.text(files::rows("pg_proc").0.column(column))
    }

    pub(super) fn is_null(&self, column: &str) -> bool {
        unescape(self.text(column)).is_none()
    }

    pub(super) fn name(&self) -> String {
        unescape(self.text("proname")).unwrap_or_default().into()
    }
}

/// The defaults of a function's last arguments.
fn last_defaults(oid: u32) -> Vec<&'static str> {
    static ALL: OnceLock<Texts> = OnceLock::new();
    let all = recorded(("defaults", "definition"), &ALL, oid).unwrap_or_default();
    // None of them has a comma in it.
    all.split(", ").filter(|s| !s.is_empty()).collect()
}

/// `pg_get_function_arg_default`: that of argument `n`, counted with those that only come out.
pub(super) fn default_of(oid: u32, n: i32) -> Option<&'static str> {
    let f = function(oid)?;
    let n = usize::try_from(n).ok()?;
    let is_input = |i: usize| {
        let mode = f.modes.get(i).map(String::as_str);
        matches!(mode, None | Some("i" | "b" | "v"))
    };
    if n == 0 || n > f.types.len() || !is_input(n - 1) {
        return None;
    }
    let of_last = last_defaults(oid);
    let before = (0..n - 1).filter(|i| is_input(*i)).count();
    let without = (f.number("pronargs") as usize).checked_sub(of_last.len())?;
    of_last.get(before.checked_sub(without)?).copied()
}

impl Path {
    /// `print_function_arguments`: the columns of the table it returns, or its arguments.
    fn arguments(&self, f: &Function, table: bool, mut defaults: bool) -> Vec<String> {
        let of_last = last_defaults(f.oid);
        let without = f.number("pronargs") as usize - of_last.len();
        let (mut out, mut inputs) = (Vec::new(), 0);
        let mut one = |i: usize, defaults: bool, inputs: &mut usize| {
            let mode = f.modes.get(i).map_or("i", |m| &**m);
            let (word, input) = match mode {
                "o" => ("OUT ", false),
                "b" => ("INOUT ", true),
                "v" => ("VARIADIC ", true),
                "t" => ("", false),
                _ => ("", true),
            };
            *inputs += usize::from(input);
            if table != (mode == "t") {
                return;
            }
            let mut s = word.to_string();
            if let Some(name) = f.names.get(i).filter(|n| !n.is_empty()) {
                s.push_str(&quote_ident(name));
                s.push(' ');
            }
            self.push_type(f.types[i], &mut s);
            if defaults && input && *inputs > without {
                s.push_str(" DEFAULT ");
                s.push_str(of_last[*inputs - without - 1]);
            }
            out.push(s);
        };
        for i in 0..f.types.len() {
            one(i, defaults, &mut inputs);
        }
        let direct = (!table && f.text("prokind") == "a")
            .then(|| direct_arguments(f.oid))
            .flatten();
        if direct == Some(f.types.len()) {
            // One that takes any number of them takes as many behind `ORDER BY`.
            defaults = false;
            one(f.types.len() - 1, defaults, &mut inputs);
        }
        if let Some(n) = direct {
            let ordered = out.split_off(n).join(", ");
            let space = if n > 0 { " " } else { "" };
            return vec![format!("{}{space}ORDER BY {ordered}", out.join(", "))];
        }
        out
    }

    pub(super) fn function_arguments(&self, oid: u32, defaults: bool) -> Option<String> {
        Some(self.arguments(&function(oid)?, false, defaults).join(", "))
    }

    pub(super) fn function_result(&self, oid: u32) -> Option<String> {
        let f = function(oid)?;
        if f.text("prokind") == "p" {
            return None;
        }
        let several = f.text("proretset") == "true";
        let columns = if several {
            self.arguments(&f, true, false)
        } else {
            Vec::new()
        };
        if !columns.is_empty() {
            return Some(format!("TABLE({})", columns.join(", ")));
        }
        let mut out = if several { "SETOF " } else { "" }.to_string();
        self.push_type(f.number("prorettype"), &mut out);
        Some(out)
    }
}
