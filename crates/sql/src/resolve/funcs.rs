//! `func_get_detail`: which function a call is of, with named arguments and those left to their
//! defaults.

use std::borrow::Cow;

use super::{Ctx, can_coerce, select_candidate};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::pgcat::{ProcRow, pg};
use crate::types::{ANY, Oid, type_name};

/// A function's name without the schema that it is in.
pub fn plain_name(name: &str) -> &str {
    let public = name.strip_prefix("public.");
    let public = public.filter(|n| pg().has_public_func(n));
    let plain = public.or_else(|| name.strip_prefix("pg_catalog."));
    plain.unwrap_or(name)
}

/// [`super::func_signature`] of a call whose last arguments are named.
pub fn call_signature(name: &str, args: &[Oid], names: &[&str]) -> String {
    let plain = args.len() - names.len();
    let a = args
        .iter()
        .enumerate()
        .map(|(i, &t)| match i.checked_sub(plain) {
            Some(k) => format!("{} => {}", names[k], type_name(t)),
            None => type_name(t).to_owned(),
        });
    format!("{name}({})", a.collect::<Vec<_>>().join(", "))
}

/// `func_get_detail` for a plain call, whose name may begin with `pg_catalog.`: the one `pg_proc` row `name(args)` resolves to.
pub fn func(name: &str, inputs: &[Oid]) -> SqlResult<&'static ProcRow> {
    func_of(name, inputs, &[], Call::Plain).map(|c| c.proc)
}

/// [`func`] for a call with `OVER`, where window functions are candidates too.
pub fn window_func(name: &str, inputs: &[Oid], names: &[&str]) -> SqlResult<&'static ProcRow> {
    func_of(name, inputs, names, Call::Window).map(|c| c.proc)
}

/// [`func`] for a call whose last arguments are named, or that leaves some to their defaults:
/// the function, and which of its arguments each of the call's is.
pub fn named_func(
    name: &str,
    inputs: &[Oid],
    names: &[&str],
) -> SqlResult<(&'static ProcRow, Vec<usize>)> {
    let c = func_of(name, inputs, names, Call::Plain)?;
    let at = c.at.unwrap_or_else(|| (0..inputs.len()).collect());
    Ok((c.proc, at))
}

/// [`named_func`] for a call whose last argument is `VARIADIC`: an array in the place of
/// a function's last arguments, which is one argument to one that has no such.
pub fn variadic_func(
    name: &str,
    inputs: &[Oid],
    names: &[&str],
) -> SqlResult<(&'static ProcRow, Vec<usize>)> {
    let c = func_of(name, inputs, names, Call::Variadic)?;
    let at = c.at.unwrap_or_else(|| (0..inputs.len()).collect());
    Ok((c.proc, at))
}

/// How a call is written.
#[derive(Clone, Copy, PartialEq)]
enum Call {
    Plain,
    /// With `OVER`.
    Window,
    /// With `VARIADIC`.
    Variadic,
}

/// A function a call may be of.
struct Callee {
    proc: &'static ProcRow,
    /// The types it declares for the call's arguments.
    args: Cow<'static, [Oid]>,
    /// Which arguments those are; `None` where they are the first.
    at: Option<Vec<usize>>,
}

impl Callee {
    /// `MatchNamedCall`: `None` if the function has no such arguments, or lacks one of those
    /// not given.
    fn new(proc: &'static ProcRow, n: usize, names: &[&str], call: Call) -> Option<Callee> {
        let array = call == Call::Variadic;
        // Values with names are gathered into no array.
        if !proc.takes(n, array) || !array && !names.is_empty() && proc.gathers().is_some() {
            return None;
        }
        if names.is_empty() {
            let args = proc.args_of(n, array);
            return Some(Callee {
                proc,
                args,
                at: None,
            });
        }
        let mut at: Vec<usize> = (0..n - names.len()).collect();
        for name in names {
            let i = proc.arg_names.iter().position(|a| a == name)?;
            if at.contains(&i) {
                return None;
            }
            at.push(i);
        }
        let given = |i| at.contains(&i);
        if !(0..proc.args.len() - proc.defaults.len()).all(given) {
            return None;
        }
        Some(Callee {
            proc,
            args: at.iter().map(|&i| proc.args[i]).collect(),
            at: Some(at),
        })
    }
}

fn func_of(name: &str, inputs: &[Oid], names: &[&str], call: Call) -> SqlResult<Callee> {
    let pg = pg();
    let shown = name;
    let name = plain_name(name);
    let all = pg.procs_by_name.get(name).into_iter().flatten();
    let mut all: Vec<Callee> = all
        .map(|&i| &pg.procs[i])
        .filter(|p| call == Call::Window || p.kind != b'w')
        .filter(|p| p.variadic != ANY || call != Call::Variadic || p.args.len() == inputs.len())
        .filter_map(|p| Callee::new(p, inputs.len(), names, call))
        .collect();
    // Of two that take the same, the one that gathers no array is meant.
    let plain: Vec<Cow<'static, [Oid]>> = all
        .iter()
        .filter(|c| c.proc.gathers().is_none())
        .map(|c| c.args.clone())
        .collect();
    all.retain(|c| c.proc.gathers().is_none() || !plain.contains(&c.args));
    let signature = || call_signature(shown, inputs, names);
    let missing = || {
        SqlError::new(
            SqlState::UNDEFINED_FUNCTION,
            format!("function {} does not exist", signature()),
        )
        .with_hint(
            "No function matches the given name and argument types. You might need to add explicit type casts.",
        )
    };
    // With names, `VARIADIC` stands before the last argument the function has.
    let checked = |c: Callee| match &c.at {
        Some(at) if call == Call::Variadic && at.last() != Some(&(at.len() - 1)) => Err(missing()),
        _ => Ok(c),
    };
    if let Some(i) = all.iter().position(|c| *c.args == *inputs) {
        return checked(all.swap_remove(i));
    }
    if !pg.procs_by_name.contains_key(name) && pg.proc_names.contains(name) {
        return Err(SqlError::unsupported(&format!("function {name}")));
    }
    all.retain(|c| can_coerce(inputs, &c.args, Ctx::Implicit));
    let chosen = match all.len() {
        0 => return Err(missing()),
        1 => 0,
        _ => {
            let cands: Vec<&[Oid]> = all.iter().map(|c| &*c.args).collect();
            select_candidate(inputs, &cands).ok_or_else(|| {
                SqlError::new(
                    SqlState::AMBIGUOUS_FUNCTION,
                    format!("function {} is not unique", signature()),
                )
                .with_hint(
                    "Could not choose a best candidate function. You might need to add explicit type casts.",
                )
            })?
        }
    };
    checked(all.swap_remove(chosen))
}
