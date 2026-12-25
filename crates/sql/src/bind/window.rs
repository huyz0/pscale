//! `transformWindowDefinitions`: the windows of a query, and the relations that compute their
//! functions, sorted as `select_active_windows` has them.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{Node, WindowDef};
use pscale_exec::expr::{Exclude, FrameMode};

use super::{Binder, Clause, inner, location};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{Expr, FrameBound, WindowCall, WindowFrame};
use crate::resolve::{self, Ctx};
use crate::types::{self, SqlType, UNKNOWN, type_name};

/// `FRAMEOPTION_*`.
const NONDEFAULT: i32 = 0x1;
const BETWEEN: i32 = 0x10;
const RANGE: i32 = 0x2;
const ROWS: i32 = 0x4;
const GROUPS: i32 = 0x8;
const START_CURRENT: i32 = 0x200;
const END_CURRENT: i32 = 0x400;
const START_PRECEDING: i32 = 0x800;
const END_PRECEDING: i32 = 0x1000;
const START_FOLLOWING: i32 = 0x2000;
const END_FOLLOWING: i32 = 0x4000;
const EXCLUDE_ROW: i32 = 0x8000;
const EXCLUDE_GROUP: i32 = 0x10000;
const EXCLUDE_TIES: i32 = 0x20000;
const OFFSETS: i32 = START_PRECEDING | END_PRECEDING | START_FOLLOWING | END_FOLLOWING;
/// `RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW`.
const DEFAULTS: i32 = RANGE | 0x20 | END_CURRENT;

/// A window as written: in `WINDOW`, or, without a name, in an `OVER`.
#[derive(Clone, Debug)]
pub(crate) struct Named {
    pub def: WindowDef,
    /// [`unplaced`], once it was asked for.
    text: Option<Unplaced>,
}

impl Named {
    pub fn new(def: WindowDef, text: Option<Unplaced>) -> Named {
        Named { def, text }
    }

    pub fn text(&mut self) -> &Unplaced {
        self.text.get_or_insert_with(|| unplaced(&self.def))
    }
}

/// What a definition says but its name, with no trace of where in the statement it does.
#[derive(Clone, Debug)]
pub(crate) struct Unplaced {
    pub text: String,
    /// Where its parts are, literals among them.
    pub places: Vec<u32>,
}

/// `def` as [`Unplaced`].
pub(super) fn unplaced(def: &WindowDef) -> Unplaced {
    let parts = (&def.partition_clause, &def.order_clause);
    let all = format!("{parts:?}{:?}{:?}", def.start_offset, def.end_offset);
    let mut out = String::with_capacity(all.len());
    let mut places = Vec::new();
    let mut rest = all.as_str();
    // Not within a string, whose quotes are escaped.
    while let Some(at) = rest.find(['"', 'l']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(number) = rest.strip_prefix("location: ") {
            rest = number.trim_start_matches(|c: char| c == '-' || c.is_ascii_digit());
            places.extend(number[..number.len() - rest.len()].parse::<u32>());
            continue;
        }
        let mut len = 1;
        if let Some(quoted) = rest.strip_prefix('"') {
            let mut escaped = false;
            let end = quoted.find(|c| {
                let ends = c == '"' && !escaped;
                escaped = c == '\\' && !escaped;
                ends
            });
            len = end.map_or(rest.len(), |n| n + 2);
        }
        out.push_str(&rest[..len]);
        rest = &rest[len..];
    }
    out.push_str(rest);
    Unplaced { text: out, places }
}

/// A key by its number, whether it descends and whether nulls come first.
pub(crate) type By = (usize, bool, bool);

/// A window once it is bound.
#[derive(Clone, Debug)]
pub(crate) struct Window {
    pub(crate) name: String,
    /// The window that it adds to, and whether it has the order of that.
    pub(crate) of: String,
    pub(crate) ordered_by_it: bool,
    pub(crate) partition: Vec<By>,
    pub(crate) order: Vec<By>,
    options: i32,
    pub(crate) frame: WindowFrame,
}

impl Window {
    /// Whether a frame is written, and whether as `BETWEEN`.
    pub(crate) fn has_frame(&self) -> bool {
        self.options & NONDEFAULT != 0
    }
    pub(crate) fn is_between(&self) -> bool {
        self.options & BETWEEN != 0
    }

    /// What its rows are sorted by.
    pub(super) fn sorted(&self) -> Vec<By> {
        let mut by = self.partition.clone();
        let more = |k: &&By| !self.partition.iter().any(|p| p.0 == k.0);
        by.extend(self.order.iter().filter(more));
        by
    }
}

/// The windows of one query level.
#[derive(Debug, Default)]
pub(crate) struct Windows {
    /// As written, those of `WINDOW` first.
    pub named: Vec<Named>,
    /// The calls, each with the number of its window.
    pub calls: Vec<(usize, WindowCall)>,
    /// The values that rows are partitioned and ordered by.
    pub keys: Vec<Expr>,
    pub(super) bound: Vec<Window>,
}

impl Windows {
    /// The parse nodes that `keys` came from.
    pub fn written(&self) -> Vec<&Node> {
        let defs = self.named.iter().map(|n| &n.def);
        defs.flat_map(|d| d.partition_clause.iter().chain(&d.order_clause))
            .collect()
    }
}

/// The types that a distance between values of type `ty` may have.
fn distances(ty: u32) -> &'static [u32] {
    match ty {
        types::INT2 | types::INT4 => &[types::INT8, types::INT4, types::INT2],
        types::INT8 => &[types::INT8],
        types::FLOAT4 | types::FLOAT8 => &[types::FLOAT8],
        types::NUMERIC => &[types::NUMERIC],
        types::DATE
        | types::TIMESTAMP
        | types::TIMESTAMPTZ
        | types::TIME
        | types::TIMETZ
        | types::INTERVAL => &[types::INTERVAL],
        _ => &[],
    }
}

impl Binder<'_> {
    /// `transformWindowDefinitions`. `keys` are those that the query's other clauses have.
    pub(super) fn window_definitions(&mut self, keys: Vec<Expr>) -> SqlResult<()> {
        self.scope().windows.keys = keys;
        let mut at = 0;
        while let Some(def) = self.scope().windows.named.get(at) {
            let def = def.def.clone();
            let bound = self.window_definition(&def)?;
            self.scope().windows.bound.push(bound);
            at += 1;
        }
        self.clause = Clause::Other;
        Ok(())
    }

    fn window_definition(&mut self, def: &WindowDef) -> SqlResult<Window> {
        let windowing = |b: &Self, m: String| b.err_at(SqlState::WINDOWING_ERROR, m, def.location);
        let find = |b: &mut Self, name: &str| {
            let bound = &b.scope().windows.bound;
            let found = bound.iter().find(|w| !name.is_empty() && w.name == name);
            found.cloned()
        };
        if find(self, &def.name).is_some() {
            let message = format!("window \"{}\" is already defined", def.name);
            return Err(windowing(self, message));
        }
        let base = match def.refname.is_empty() {
            true => None,
            false => match find(self, &def.refname) {
                Some(w) => Some(w),
                None => return Err(self.no_window(&def.refname, def.location)),
            },
        };
        let mut order = self.window_order(&def.order_clause)?;
        let mut partition = self.window_partition(&def.partition_clause, &order)?;
        let mut ordered_by_it = false;
        if let Some(base) = base {
            let refuse = |b: &Self, what: &str| {
                let message = format!("cannot override {what} clause of window \"{}\"", base.name);
                Err(windowing(b, message))
            };
            if !partition.is_empty() {
                return refuse(self, "PARTITION BY");
            }
            if !order.is_empty() && !base.order.is_empty() {
                return refuse(self, "ORDER BY");
            }
            if base.options != DEFAULTS {
                let message = format!(
                    "cannot copy window \"{}\" because it has a frame clause",
                    base.name
                );
                let e = windowing(self, message);
                let bare = def.name.is_empty() && order.is_empty() && def.frame_options == DEFAULTS;
                return Err(match bare {
                    true => e.with_hint("Omit the parentheses in this OVER clause."),
                    false => e,
                });
            }
            partition = base.partition;
            ordered_by_it = order.is_empty() && !base.order.is_empty();
            if order.is_empty() {
                order = base.order;
            }
        }
        let options = def.frame_options;
        if options & RANGE != 0 && options & OFFSETS != 0 && order.len() != 1 {
            let m = "RANGE with offset PRECEDING/FOLLOWING requires exactly one ORDER BY column";
            return Err(windowing(self, m.into()));
        }
        if options & GROUPS != 0 && order.is_empty() {
            let m = "GROUPS mode requires an ORDER BY clause";
            return Err(windowing(self, m.into()));
        }
        let key = order
            .first()
            .map(|k| self.scope().windows.keys[k.0].ty().oid);
        let start = self.frame_offset(options, key, def.start_offset.as_deref())?;
        let end = self.frame_offset(options, key, def.end_offset.as_deref())?;
        Ok(Window {
            name: def.name.clone(),
            of: def.refname.clone(),
            ordered_by_it,
            partition,
            order,
            options,
            frame: WindowFrame {
                mode: match options {
                    o if o & ROWS != 0 => FrameMode::Rows,
                    o if o & GROUPS != 0 => FrameMode::Groups,
                    _ => FrameMode::Range,
                },
                start: match start {
                    Some(e) if options & START_PRECEDING != 0 => FrameBound::Preceding(e),
                    Some(e) => FrameBound::Following(e),
                    None if options & START_CURRENT != 0 => FrameBound::Current,
                    None => FrameBound::First,
                },
                end: match end {
                    Some(e) if options & END_PRECEDING != 0 => FrameBound::Preceding(e),
                    Some(e) => FrameBound::Following(e),
                    None if options & END_CURRENT != 0 => FrameBound::Current,
                    None => FrameBound::Last,
                },
                exclude: match options {
                    o if o & EXCLUDE_ROW != 0 => Exclude::Row,
                    o if o & EXCLUDE_GROUP != 0 => Exclude::Group,
                    o if o & EXCLUDE_TIES != 0 => Exclude::Ties,
                    _ => Exclude::Nothing,
                },
            },
        })
    }

    /// The number of the key that `n` is (`findTargetlistEntrySQL99`).
    fn window_key(&mut self, n: &Node) -> SqlResult<(usize, u32)> {
        let e = self.expr(n)?;
        let e = self.resolve_unknown_as_text(e);
        let ty = e.ty().oid;
        let keys = std::mem::take(&mut self.scope().windows.keys);
        let found = keys.iter().position(|k| self.same(k, &e));
        let own = &mut self.scope().windows.keys;
        *own = keys;
        if found.is_none() {
            own.push(e);
        }
        Ok((found.unwrap_or(own.len() - 1), ty))
    }

    fn window_order(&mut self, list: &[Node]) -> SqlResult<Vec<By>> {
        self.clause = Clause::WindowOrder;
        let mut out: Vec<By> = Vec::with_capacity(list.len());
        for n in list {
            let Some(N::SortBy(s)) = inner(n) else {
                continue;
            };
            let empty = Node::default();
            let (key, ty) = self.window_key(s.node.as_deref().unwrap_or(&empty))?;
            let (desc, nulls_first) = self.sort_order(s, ty)?;
            if !out.iter().any(|k| k.0 == key) {
                out.push((key, desc, nulls_first));
            }
        }
        Ok(out)
    }

    /// The keys of `PARTITION BY`, each sorted as `order` has it, where it does.
    fn window_partition(&mut self, list: &[Node], order: &[By]) -> SqlResult<Vec<By>> {
        self.clause = Clause::WindowPartition;
        let mut out: Vec<By> = Vec::with_capacity(list.len());
        for n in list {
            let (key, ty) = self.window_key(n)?;
            self.compared(ty, location(n))?;
            if !types::is_ordered(types::element_type(ty).unwrap_or(ty)) {
                // The planner says so, once all else is right.
                let m = "could not implement window PARTITION BY";
                let e = SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, m)
                    .with_detail("Window partitioning columns must be of sortable datatypes.");
                self.pending.get_or_insert(e);
            }
            if !out.iter().any(|k| k.0 == key) {
                let sorted = order.iter().find(|k| k.0 == key);
                out.push(sorted.copied().unwrap_or((key, false, false)));
            }
        }
        Ok(out)
    }

    /// `transformFrameOffset`: `key` is the type of the first key that rows are ordered by.
    fn frame_offset(
        &mut self,
        options: i32,
        key: Option<u32>,
        n: Option<&Node>,
    ) -> SqlResult<Option<Expr>> {
        let Some(n) = n else { return Ok(None) };
        let (clause, what) = match options {
            o if o & ROWS != 0 => (Clause::WindowRows, "ROWS"),
            o if o & GROUPS != 0 => (Clause::WindowGroups, "GROUPS"),
            _ => (Clause::WindowRange, "RANGE"),
        };
        self.clause = clause;
        let e = self.expr(n)?;
        let ty = match clause {
            Clause::WindowRange => self.distance_type(key.unwrap_or(UNKNOWN), &e, location(n))?,
            _ => types::INT8,
        };
        let e = self.coerce_to(e, SqlType::new(ty), what, location(n))?;
        self.no_variables(&e, what, location(n))?;
        Ok(Some(e))
    }

    /// The type of a distance between keys of type `key` that is given as `e`.
    fn distance_type(&self, key: u32, e: &Expr, loc: i32) -> SqlResult<u32> {
        let of = match key {
            types::VARCHAR => types::TEXT,
            types::CIDR => types::INET,
            t if types::element_type(t).is_some() => types::ANYARRAY,
            t => t,
        };
        let given = e.ty().oid;
        let refuse = |what: String, hint: &str| {
            let message = format!("RANGE with offset PRECEDING/FOLLOWING {what}");
            let e = self.err_at(SqlState::FEATURE_NOT_SUPPORTED, message, loc);
            Err(if hint.is_empty() {
                e
            } else {
                e.with_hint(hint)
            })
        };
        let (of_name, given_name) = (type_name(of), type_name(given));
        let all = distances(of);
        if all.is_empty() {
            return refuse(format!("is not supported for column type {of_name}"), "");
        }
        let fit = |t: &&u32| resolve::can_coerce(&[given], &[**t], Ctx::Implicit);
        let fitting: Vec<u32> = all.iter().filter(fit).copied().collect();
        let preferred = if given == UNKNOWN { of } else { given };
        match fitting[..] {
            [] => refuse(
                format!("is not supported for column type {of_name} and offset type {given_name}"),
                "Cast the offset value to an appropriate type.",
            ),
            [one] => Ok(one),
            _ if fitting.contains(&preferred) => Ok(preferred),
            _ => refuse(
                format!(
                    "has multiple interpretations for column type {of_name} and offset type {given_name}"
                ),
                "Cast the offset value to the exact intended type.",
            ),
        }
    }
}
