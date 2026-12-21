//! Postgres's operator, function and cast resolution (`parse_oper.c`, `parse_func.c`,
//! `parse_coerce.c`), run over Postgres 17's own catalog rows (`pgcat`), so the answer is the
//! one Postgres gives by construction. Types outside the subset are still candidates, as they
//! are in Postgres; a resolution that lands on one is refused by the binder.

use crate::error::{SqlError, SqlResult, SqlState};
use crate::pgcat::{OpRow, ProcRow, pg};
use crate::types::{ANY, Oid, UNKNOWN, category, is_polymorphic, row, type_name};

/// How strong a coercion may be (`CoercionContext`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Ctx {
    /// Applied silently in expressions.
    Implicit,
    /// Applied when storing into a column.
    Assignment,
    /// Only with `CAST` or `::`.
    Explicit,
}

/// How a value is coerced (`CoercionPathType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Path {
    /// Same representation: relabel only.
    Relabel,
    /// Through a cast function.
    Func(Oid),
    /// Through the source's output and the target's input function.
    Io,
}

const STRING: u8 = b'S';

/// `find_coercion_pathway` for two different non-array types.
pub fn coercion_path(source: Oid, target: Oid, ctx: Ctx) -> Option<Path> {
    if source == target {
        return Some(Path::Relabel);
    }
    if let Some(c) = pg().casts.get(&(source, target)) {
        let needed = match c.context {
            b'i' => Ctx::Implicit,
            b'a' => Ctx::Assignment,
            _ => Ctx::Explicit,
        };
        return (ctx >= needed).then_some(match c.method {
            b'f' => Path::Func(c.func),
            b'i' => Path::Io,
            _ => Path::Relabel,
        });
    }
    let arrays =
        row(target).is_some_and(|t| t.elem != 0) && row(source).is_some_and(|t| t.elem != 0);
    if arrays {
        // Array coercion; arrays are outside the subset, so the binder refuses it later.
        let (s, t) = (
            row(source).map_or(0, |r| r.elem),
            row(target).map_or(0, |r| r.elem),
        );
        if coercion_path(s, t, ctx).is_some() {
            return Some(Path::Io);
        }
    }
    if ctx >= Ctx::Assignment && category(target) == STRING {
        return Some(Path::Io);
    }
    if ctx >= Ctx::Explicit && category(source) == STRING {
        return Some(Path::Io);
    }
    None
}

/// `can_coerce_type`.
pub fn can_coerce(inputs: &[Oid], targets: &[Oid], ctx: Ctx) -> bool {
    let mut generics = false;
    for (&i, &t) in inputs.iter().zip(targets) {
        if i == t || t == ANY {
            continue;
        }
        if is_polymorphic(t) {
            generics = true;
            continue;
        }
        if i == UNKNOWN || coercion_path(i, t, ctx).is_some() {
            continue;
        }
        return false;
    }
    !generics || generic_consistent(inputs, targets)
}

fn is_array(oid: Oid) -> bool {
    row(oid).is_some_and(|t| t.elem != 0 && t.category == b'A')
}

fn kind(oid: Oid) -> u8 {
    row(oid).map_or(b'b', |t| t.kind)
}

/// `check_generic_type_consistency`, for the polymorphic families: `anyelement` (with
/// `anyarray`, `anynonarray`, `anyenum`, `anyrange`, `anymultirange`) and `anycompatible`.
fn generic_consistent(inputs: &[Oid], targets: &[Oid]) -> bool {
    let mut elem: Option<Oid> = None;
    let mut nonarray = false;
    let mut enum_ = false;
    let mut compatible = Vec::new();
    let agree = |e: &mut Option<Oid>, t: Oid| match e {
        Some(x) if *x != t => false,
        _ => {
            *e = Some(t);
            true
        }
    };
    for (&i, &t) in inputs.iter().zip(targets) {
        if i == UNKNOWN {
            continue;
        }
        match t {
            2283 | 2776 | 3500 => {
                nonarray |= t == 2776;
                enum_ |= t == 3500;
                if !agree(&mut elem, i) {
                    return false;
                }
            }
            2277 => {
                // anyarray: the input must be an array; its element type joins the family.
                if !is_array(i) {
                    return false;
                }
                let e = row(i).map_or(0, |r| r.elem);
                if !agree(&mut elem, e) {
                    return false;
                }
            }
            3831 | 4537 | 5080 | 4538 => {
                let want = if matches!(t, 3831 | 5080) { b'r' } else { b'm' };
                if kind(i) != want {
                    return false;
                }
            }
            5077 | 5079 => {
                if t == 5079 && is_array(i) {
                    return false;
                }
                compatible.push(i);
            }
            5078 => {
                if !is_array(i) {
                    return false;
                }
                compatible.push(row(i).map_or(0, |r| r.elem));
            }
            _ => {}
        }
    }
    if let Some(e) = elem {
        if nonarray && is_array(e) {
            return false;
        }
        if enum_ && kind(e) != b'e' {
            return false;
        }
    }
    compatible.is_empty() || select_common(&compatible).is_some()
}

/// `select_common_type`'s choice among non-`unknown` inputs, or `None` when two inputs are in
/// different categories. All-`unknown` (or empty) resolves to `text`.
pub fn select_common(types: &[Oid]) -> Option<Oid> {
    let mut known = types.iter().copied().filter(|&t| t != UNKNOWN);
    let Some(mut ptype) = known.next() else {
        return Some(crate::types::TEXT);
    };
    if types.iter().all(|&t| t == ptype || t == UNKNOWN) {
        return Some(ptype);
    }
    let pcat = category(ptype);
    let mut ppref = crate::types::is_preferred(ptype);
    for ntype in known {
        if ntype == ptype {
            continue;
        }
        if category(ntype) != pcat {
            return None;
        }
        if !ppref
            && can_coerce(&[ptype], &[ntype], Ctx::Implicit)
            && !can_coerce(&[ntype], &[ptype], Ctx::Implicit)
        {
            ptype = ntype;
            ppref = crate::types::is_preferred(ptype);
        }
    }
    Some(ptype)
}

/// `select_common_type` with Postgres's error: `CASE types integer and text cannot be matched`.
pub fn select_common_type(types: &[Oid], context: &str) -> SqlResult<Oid> {
    if let Some(t) = select_common(types) {
        return Ok(t);
    }
    let mut known = types.iter().copied().filter(|&t| t != UNKNOWN);
    let first = known.next().unwrap_or(UNKNOWN);
    let other = known
        .find(|&t| category(t) != category(first))
        .unwrap_or(UNKNOWN);
    Err(SqlError::new(
        SqlState::DATATYPE_MISMATCH,
        format!(
            "{context} types {} and {} cannot be matched",
            type_name(first),
            type_name(other)
        ),
    ))
}

/// `IsPreferredType`.
fn is_preferred_in(cat: u8, oid: Oid) -> bool {
    row(oid).is_some_and(|t| (t.category == cat || cat == 0) && t.preferred)
}

/// `func_select_candidate`: the best of several candidates (each an argument type list), or
/// `None` when no single one is best.
pub fn select_candidate(inputs: &[Oid], cands: &[&[Oid]]) -> Option<usize> {
    let mut live: Vec<usize> = (0..cands.len()).collect();
    let nunknowns = inputs.iter().filter(|&&t| t == UNKNOWN).count();
    // Most exact matches on the known inputs.
    let keep_best = |live: &mut Vec<usize>, score: &dyn Fn(usize) -> usize| {
        let best = live.iter().map(|&c| score(c)).max().unwrap_or(0);
        live.retain(|&c| score(c) == best);
    };
    keep_best(&mut live, &|c| {
        inputs
            .iter()
            .zip(cands[c])
            .filter(|(i, a)| **i != UNKNOWN && *i == *a)
            .count()
    });
    if live.len() == 1 {
        return Some(live[0]);
    }
    // Exact or preferred-in-the-input's-category matches.
    keep_best(&mut live, &|c| {
        inputs
            .iter()
            .zip(cands[c])
            .filter(|(i, a)| **i != UNKNOWN && (*i == *a || is_preferred_in(category(**i), **a)))
            .count()
    });
    if live.len() == 1 {
        return Some(live[0]);
    }
    if nunknowns == 0 {
        return None;
    }
    // Resolve the unknown inputs by the categories the candidates want there.
    let mut slots = vec![(0u8, false); inputs.len()];
    let mut resolved = true;
    for (i, &input) in inputs.iter().enumerate() {
        if input != UNKNOWN {
            continue;
        }
        let (mut cat, mut pref, mut conflict) = (0u8, false, false);
        for &c in &live {
            let t = cands[c][i];
            let (ccat, cpref) = (category(t), row(t).is_some_and(|r| r.preferred));
            if cat == 0 {
                (cat, pref) = (ccat, cpref);
            } else if ccat == cat {
                pref |= cpref;
            } else if ccat == STRING {
                (cat, pref) = (ccat, cpref);
            } else {
                conflict = true;
            }
        }
        if conflict && cat != STRING {
            resolved = false;
            break;
        }
        slots[i] = (cat, pref);
    }
    if resolved {
        let kept: Vec<usize> = live
            .iter()
            .copied()
            .filter(|&c| {
                inputs.iter().enumerate().all(|(i, &input)| {
                    if input != UNKNOWN {
                        return true;
                    }
                    let t = cands[c][i];
                    let (cat, pref) = slots[i];
                    category(t) == cat && (!pref || row(t).is_some_and(|r| r.preferred))
                })
            })
            .collect();
        if !kept.is_empty() {
            live = kept;
        }
        if live.len() == 1 {
            return Some(live[0]);
        }
    }
    // Last gasp: unknowns take the one known type, if all known inputs share it.
    if nunknowns < inputs.len() {
        let mut known = inputs.iter().copied().filter(|&t| t != UNKNOWN);
        let first = known.next()?;
        if known.all(|t| t == first) {
            let assumed = vec![first; inputs.len()];
            let mut fits = live
                .iter()
                .copied()
                .filter(|&c| can_coerce(&assumed, cands[c], Ctx::Implicit));
            let one = fits.next();
            if one.is_some() && fits.next().is_none() {
                return one;
            }
        }
    }
    None
}

/// The operator's signature as Postgres's messages print it.
fn op_signature(name: &str, left: Option<Oid>, right: Oid) -> String {
    match left {
        Some(l) => format!("{} {name} {}", type_name(l), type_name(right)),
        None => format!("{name} {}", type_name(right)),
    }
}

/// `oper` and `left_oper`: resolves `left name right` (prefix when `left` is `None`).
pub fn oper(name: &str, left: Option<Oid>, right: Oid) -> SqlResult<&'static OpRow> {
    let pg = pg();
    let kind = if left.is_some() { b'b' } else { b'l' };
    let all: Vec<&OpRow> = pg
        .ops_by_name
        .get(name)
        .map(|v| {
            v.iter()
                .map(|&i| &pg.operators[i])
                .filter(|o| o.kind == kind)
                .collect()
        })
        .unwrap_or_default();
    let lft = |o: &OpRow| if kind == b'b' { Some(o.left) } else { None };
    // binary_oper_exact: an unknown side takes the other side's type.
    let (mut l, mut r) = (left, right);
    if let Some(lt) = l {
        if lt == UNKNOWN && r != 0 {
            l = Some(r);
        } else if r == UNKNOWN {
            r = lt;
        }
    }
    if let Some(o) = all.iter().find(|o| lft(o) == l && o.right == r) {
        return Ok(o);
    }
    let inputs: Vec<Oid> = left.into_iter().chain([right]).collect();
    let args: Vec<Vec<Oid>> = all
        .iter()
        .map(|o| lft(o).into_iter().chain([o.right]).collect())
        .collect();
    let matching: Vec<usize> = (0..all.len())
        .filter(|&i| can_coerce(&inputs, &args[i], Ctx::Implicit))
        .collect();
    let chosen = match matching.len() {
        0 => None,
        1 => Some(matching[0]),
        _ => {
            let cands: Vec<&[Oid]> = matching.iter().map(|&i| args[i].as_slice()).collect();
            match select_candidate(&inputs, &cands) {
                Some(k) => Some(matching[k]),
                None => {
                    return Err(SqlError::new(
                        SqlState::AMBIGUOUS_FUNCTION,
                        format!("operator is not unique: {}", op_signature(name, left, right)),
                    )
                    .with_hint(
                        "Could not choose a best candidate operator. You might need to add explicit type casts.",
                    ));
                }
            }
        }
    };
    chosen.map(|i| all[i]).ok_or_else(|| {
        SqlError::new(
            SqlState::UNDEFINED_FUNCTION,
            format!("operator does not exist: {}", op_signature(name, left, right)),
        )
        .with_hint(
            "No operator matches the given name and argument types. You might need to add explicit type casts.",
        )
    })
}

/// The function's signature as Postgres's messages print it.
pub fn func_signature(name: &str, args: &[Oid]) -> String {
    let a: Vec<&str> = args.iter().map(|&t| type_name(t)).collect();
    format!("{name}({})", a.join(", "))
}

/// `func_get_detail` for a plain call: the one `pg_proc` row `name(args)` resolves to.
pub fn func(name: &str, inputs: &[Oid]) -> SqlResult<&'static ProcRow> {
    func_of(name, inputs, false)
}

/// [`func`] for a call with `OVER`, where window functions are candidates too.
pub fn window_func(name: &str, inputs: &[Oid]) -> SqlResult<&'static ProcRow> {
    func_of(name, inputs, true)
}

fn func_of(name: &str, inputs: &[Oid], window: bool) -> SqlResult<&'static ProcRow> {
    let pg = pg();
    let all: Vec<&ProcRow> = pg
        .procs_by_name
        .get(name)
        .map(|v| {
            v.iter()
                .map(|&i| &pg.procs[i])
                .filter(|p| {
                    p.args.len() == inputs.len() && p.variadic == 0 && (window || p.kind != b'w')
                })
                .collect()
        })
        .unwrap_or_default();
    if let Some(p) = all.iter().find(|p| p.args == inputs) {
        return Ok(p);
    }
    if !pg.procs_by_name.contains_key(name) && pg.proc_names.contains(name) {
        return Err(SqlError::unsupported(&format!("function {name}")));
    }
    let matching: Vec<&ProcRow> = all
        .iter()
        .copied()
        .filter(|p| can_coerce(inputs, &p.args, Ctx::Implicit))
        .collect();
    let undefined = || {
        SqlError::new(
            SqlState::UNDEFINED_FUNCTION,
            format!("function {} does not exist", func_signature(name, inputs)),
        )
        .with_hint(
            "No function matches the given name and argument types. You might need to add explicit type casts.",
        )
    };
    match matching.len() {
        0 => Err(undefined()),
        1 => Ok(matching[0]),
        _ => {
            let cands: Vec<&[Oid]> = matching.iter().map(|p| p.args.as_slice()).collect();
            select_candidate(inputs, &cands)
                .map(|k| matching[k])
                .ok_or_else(|| {
                    SqlError::new(
                        SqlState::AMBIGUOUS_FUNCTION,
                        format!("function {} is not unique", func_signature(name, inputs)),
                    )
                    .with_hint(
                        "Could not choose a best candidate function. You might need to add explicit type casts.",
                    )
                })
        }
    }
}

/// The result type of a polymorphic call: the type its `anyelement` or `anycompatible`
/// family resolved to (`enforce_generic_type_consistency`, for non-array results).
pub fn resolve_polymorphic(result: Oid, inputs: &[Oid], declared: &[Oid]) -> SqlResult<Oid> {
    if !is_polymorphic(result) {
        return Ok(result);
    }
    let elem: Vec<Oid> = inputs
        .iter()
        .zip(declared)
        .filter(|(i, d)| **i != UNKNOWN && matches!(**d, 2283 | 2776 | 3500))
        .map(|(i, _)| *i)
        .collect();
    let compat: Vec<Oid> = inputs
        .iter()
        .zip(declared)
        .filter(|(_, d)| matches!(**d, 5077 | 5079))
        .map(|(i, _)| *i)
        .collect();
    match result {
        2283 | 2776 | 3500 => elem.first().copied().ok_or_else(|| {
            SqlError::new(
                SqlState::DATATYPE_MISMATCH,
                "could not determine polymorphic type because input has type unknown",
            )
        }),
        5077 | 5079 => select_common_type(&compat, "polymorphic"),
        _ => Err(SqlError::unsupported(
            "a polymorphic array, range or enum result",
        )),
    }
}

#[cfg(test)]
mod tests;
