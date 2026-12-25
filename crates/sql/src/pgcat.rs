//! Postgres 17's catalog rows that name and type resolution read: every type, operator and
//! cast, and the subset's functions. `scripts/pg-oracle.py catalog` writes them from a real
//! server into `pgcat/*.tsv`; they are parsed once, at first use.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use crate::types::{ANY, INT4, NAME, Oid, SqlType, TIMESTAMPTZ, VARCHAR, sql_name};

/// A `pg_type` row.
#[derive(Debug)]
pub(crate) struct TypeRow {
    pub oid: Oid,
    pub name: &'static str,
    pub category: u8,
    pub preferred: bool,
    /// `typtype`: `b` base, `p` pseudo, `e` enum, `r` range, `m` multirange, `d` domain.
    pub kind: u8,
    /// `typelem`: nonzero for an array type.
    pub elem: Oid,
}

/// A `pg_operator` row with its function's volatility and strictness.
#[derive(Debug)]
pub(crate) struct OpRow {
    pub oid: Oid,
    pub name: &'static str,
    /// `l` for a prefix operator, `b` for a binary one.
    pub kind: u8,
    pub left: Oid,
    pub right: Oid,
    pub result: Oid,
    /// The function it is.
    pub proc: Oid,
    #[expect(
        dead_code,
        reason = "read by the planner: folding needs volatility, join reordering the commutator"
    )]
    pub commutator: Oid,
    #[expect(
        dead_code,
        reason = "read by the planner: folding needs volatility, join reordering the commutator"
    )]
    pub negator: Oid,
    #[expect(
        dead_code,
        reason = "read by the planner: folding needs volatility, join reordering the commutator"
    )]
    pub volatility: u8,
}

/// A `pg_cast` row.
#[derive(Debug)]
pub(crate) struct CastRow {
    pub func: Oid,
    /// `i` implicit, `a` assignment, `e` explicit.
    pub context: u8,
    /// `f` function, `i` input/output, `b` binary.
    pub method: u8,
}

/// A `pg_proc` row.
#[derive(Debug)]
pub(crate) struct ProcRow {
    pub oid: Oid,
    pub name: &'static str,
    pub args: Vec<Oid>,
    pub result: Oid,
    /// `f` function, `a` aggregate, `w` window.
    pub kind: u8,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "a test compares it with `Func::is_stable`")
    )]
    pub volatility: u8,
    pub variadic: Oid,
    pub retset: bool,
    /// The names of `args`; empty if they have none.
    pub arg_names: Vec<&'static str>,
    /// The defaults of the last of `args`, as text that their types read.
    pub defaults: Vec<&'static str>,
}

/// The parsed tables and their indexes.
pub(crate) struct PgCatalog {
    pub types: BTreeMap<Oid, TypeRow>,
    pub operators: Vec<OpRow>,
    pub ops_by_name: BTreeMap<&'static str, Vec<usize>>,
    pub op_by_oid: BTreeMap<Oid, usize>,
    pub casts: BTreeMap<(Oid, Oid), CastRow>,
    pub procs: Vec<ProcRow>,
    pub procs_by_name: BTreeMap<&'static str, Vec<usize>>,
    /// Every `pg_catalog` function name, the subset's and the rest, and pgvector's missing ones.
    pub proc_names: BTreeSet<&'static str>,
    /// Every relation in `pg_catalog` and `information_schema`, which pscale does not expose.
    pub system_relations: BTreeSet<&'static str>,
    /// The names messages give array types, such as `integer[]`.
    pub array_names: BTreeMap<Oid, String>,
    /// Type OIDs by name.
    pub types_by_name: BTreeMap<&'static str, Oid>,
}

/// The first OID of the extension `vector`, whose types and functions are in the schema `public`.
pub(crate) const EXTENSION: Oid = 9000;

/// The first OID of what `information_schema` has.
const INFORMATION_SCHEMA: Oid = 12_000;

/// Whether the function or operator `oid` is in the schema.
fn is_in(schema: &str, oid: Oid) -> bool {
    match schema {
        "pg_catalog" => oid < EXTENSION,
        "public" => (EXTENSION..INFORMATION_SCHEMA).contains(&oid),
        "information_schema" => oid >= INFORMATION_SCHEMA,
        _ => false,
    }
}

/// A name of a function or an operator without the schema before it, and whether one with this OID is
/// in that schema, or in one that needs no name if there is none.
pub(crate) fn split_schema(name: &str) -> (&str, impl Fn(Oid) -> bool + Copy + use<>) {
    let of = |schema: &'static str| {
        let name = name.strip_prefix(schema)?.strip_prefix('.')?;
        Some((name, Some(schema)))
    };
    let schemas = ["pg_catalog", "public", "information_schema"];
    let (name, schema) = schemas.into_iter().find_map(of).unwrap_or((name, None));
    // No search path has `information_schema` but one that a session sets.
    let on_path = |oid| oid < INFORMATION_SCHEMA;
    (name, move |oid| {
        schema.map_or(on_path(oid), |s| is_in(s, oid))
    })
}

/// The type under a domain of `information_schema`. A value of one has that type here, and the
/// checks of `cardinal_number` and `yes_or_no` are not made.
pub(crate) fn domain(name: &str) -> Option<SqlType> {
    Some(match name {
        "cardinal_number" => SqlType::new(INT4),
        "character_data" => SqlType::new(VARCHAR),
        "sql_identifier" => SqlType::new(NAME),
        "time_stamp" => SqlType::with_typmod(TIMESTAMPTZ, 2),
        // Three characters and the four bytes that a length counts too.
        "yes_or_no" => SqlType::with_typmod(VARCHAR, 7),
        _ => return None,
    })
}

/// Whether pgvector has a type `name` that is missing here.
pub(crate) fn is_missing_vector(name: &str) -> bool {
    matches!(name, "halfvec" | "_halfvec" | "sparsevec" | "_sparsevec")
}

impl PgCatalog {
    /// Whether a function `name` is in the schema.
    pub fn has_func(&self, schema: &str, name: &str) -> bool {
        let all = self.procs_by_name.get(name).into_iter().flatten();
        let known = schema == "pg_catalog" && self.proc_names.contains(name);
        known || all.into_iter().any(|&i| is_in(schema, self.procs[i].oid))
    }

    /// Whether `public.name` is a type of an extension.
    pub fn has_public_type(&self, name: &str) -> bool {
        let oid = self.types_by_name.get(name);
        oid.is_some_and(|&oid| oid >= EXTENSION)
    }
}

impl ProcRow {
    /// How many arguments an aggregate over an ordered set has before `WITHIN GROUP`; 0 of
    /// one that takes as many as it has keys. `None` for any other function.
    pub fn direct_args(&self) -> Option<usize> {
        match self.name {
            "percentile_cont" | "percentile_disc" => Some(1),
            "mode" => Some(0),
            _ => (self.kind == b'a' && self.variadic == ANY).then_some(0),
        }
    }

    /// The type of the values that a call's last arguments are, which reach the function as
    /// one array.
    pub fn gathers(&self) -> Option<Oid> {
        (!matches!(self.variadic, 0 | ANY)).then_some(self.variadic)
    }

    /// Whether a call with `n` arguments may be of this function: a `VARIADIC` one stands for
    /// one or more, but for itself where the call says `VARIADIC` too (`array`) and it is no
    /// `"any"`. Defaults stand for the last arguments.
    pub fn takes(&self, n: usize, array: bool) -> bool {
        let all = self.args.len();
        let given = (all - self.defaults.len()..=all).contains(&n);
        given || n > all && self.variadic != 0 && (self.variadic == ANY || !array)
    }

    /// The types it declares for a call with `n` arguments, which it takes.
    pub fn args_of(&self, n: usize, array: bool) -> Cow<'_, [Oid]> {
        if let Some(one) = self.gathers()
            && !array
            && n >= self.args.len()
        {
            let mut args = self.args.clone();
            args.truncate(args.len() - 1);
            args.resize(n, one);
            return Cow::Owned(args);
        }
        if let Some(args) = self.args.get(..n) {
            return Cow::Borrowed(args);
        }
        let mut args = self.args.clone();
        args.resize(n, ANY);
        Cow::Owned(args)
    }
}

const TYPES: &str = include_str!("pgcat/types.tsv");
const OPERATORS: &str = include_str!("pgcat/operators.tsv");
const CASTS: &str = include_str!("pgcat/casts.tsv");
const PROCS: &str = include_str!("pgcat/procs.tsv");
/// Functions that Postgres has since version 18.
const LATER_PROCS: &str = include_str!("pgcat/later_procs.tsv");
/// The extension `vector`, which every database has.
const VECTOR_TYPES: &str = include_str!("pgcat/vector_types.tsv");
const VECTOR_OPERATORS: &str = include_str!("pgcat/vector_operators.tsv");
const VECTOR_CASTS: &str = include_str!("pgcat/vector_casts.tsv");
const VECTOR_PROCS: &str = include_str!("pgcat/vector_procs.tsv");
/// pscale's own functions.
const OWN_PROCS: &str = include_str!("pgcat/own_procs.tsv");
const PROCNAMES: &str = include_str!("pgcat/procnames.tsv");
const RELNAMES: &str = include_str!("pgcat/relnames.tsv");

/// The catalog, parsed on first use.
pub(crate) fn pg() -> &'static PgCatalog {
    static PG: OnceLock<PgCatalog> = OnceLock::new();
    PG.get_or_init(load)
}

fn rows(text: &'static str) -> impl Iterator<Item = Vec<&'static str>> {
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .map(|l| l.split('\t').collect())
}

fn oid(s: &str) -> Oid {
    s.parse().unwrap_or(0)
}

fn byte(s: &str) -> u8 {
    s.as_bytes().first().copied().unwrap_or(b'?')
}

/// A default as `pg_get_expr` writes it, `0`, `'NFC'::text` or `NULL::text`, as its text. (None
/// of the functions kept has a null one.)
fn default_text(s: &'static str) -> Option<&'static str> {
    match s.strip_prefix('\'') {
        Some(quoted) => quoted.split('\'').next(),
        None => Some(s).filter(|s| !s.is_empty()),
    }
}

fn load() -> PgCatalog {
    let types: BTreeMap<Oid, TypeRow> = rows(TYPES)
        .chain(rows(VECTOR_TYPES))
        .map(|r| {
            let t = TypeRow {
                oid: oid(r[0]),
                name: r[1],
                category: byte(r[2]),
                preferred: r[3] == "t",
                kind: byte(r[4]),
                elem: oid(r[5]),
            };
            (t.oid, t)
        })
        .collect();
    let operators: Vec<OpRow> = rows(OPERATORS)
        .chain(rows(VECTOR_OPERATORS))
        .map(|r| OpRow {
            oid: oid(r[0]),
            name: r[1],
            kind: byte(r[2]),
            left: oid(r[3]),
            right: oid(r[4]),
            result: oid(r[5]),
            proc: oid(r[6]),
            commutator: oid(r[7]),
            negator: oid(r[8]),
            volatility: byte(r[9]),
        })
        .collect();
    let mut ops_by_name: BTreeMap<&'static str, Vec<usize>> = BTreeMap::new();
    let mut op_by_oid = BTreeMap::new();
    for (i, o) in operators.iter().enumerate() {
        ops_by_name.entry(o.name).or_default().push(i);
        op_by_oid.insert(o.oid, i);
    }
    let casts = rows(CASTS)
        .chain(rows(VECTOR_CASTS))
        .map(|r| {
            (
                (oid(r[0]), oid(r[1])),
                CastRow {
                    func: oid(r[2]),
                    context: byte(r[3]),
                    method: byte(r[4]),
                },
            )
        })
        .collect();
    let procs: Vec<ProcRow> = rows(PROCS)
        .chain(rows(LATER_PROCS))
        .chain(rows(VECTOR_PROCS))
        .chain(rows(OWN_PROCS))
        .map(|r| ProcRow {
            oid: oid(r[0]),
            name: r[1],
            args: r[2].split(',').filter(|a| !a.is_empty()).map(oid).collect(),
            result: oid(r[3]),
            kind: byte(r[4]),
            volatility: byte(r[5]),
            variadic: oid(r[7]),
            retset: r[8] == "t",
            arg_names: r[9].split(',').filter(|a| !a.is_empty()).collect(),
            defaults: r[10].split(", ").filter_map(default_text).collect(),
        })
        .collect();
    let mut procs_by_name: BTreeMap<&'static str, Vec<usize>> = BTreeMap::new();
    for (i, p) in procs.iter().enumerate() {
        procs_by_name.entry(p.name).or_default().push(i);
    }
    let missing = ["binary_quantize", "vector_avg"];
    let proc_names = rows(PROCNAMES).map(|r| r[0]).chain(missing).collect();
    let system_relations = rows(RELNAMES).map(|r| r[0]).collect();
    let types_by_name = types.values().map(|t: &TypeRow| (t.name, t.oid)).collect();
    // `int2vector` and its like are of the category too, by names of their own.
    let arrays = types
        .values()
        .filter(|t| t.elem != 0 && t.name.starts_with('_'));
    let array_names = arrays
        .map(|t| {
            let name = |oid| types.get(&oid).map_or("???", |e| e.name);
            let element = sql_name(t.elem).unwrap_or_else(|| name(t.elem));
            (t.oid, format!("{element}[]"))
        })
        .collect();
    PgCatalog {
        array_names,
        types_by_name,
        proc_names,
        system_relations,
        types,
        operators,
        ops_by_name,
        op_by_oid,
        casts,
        procs,
        procs_by_name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_load_and_index() {
        let pg = pg();
        assert_eq!(pg.types[&23].name, "int4");
        assert!(pg.types[&1007].elem == 23, "int4[] is an array of int4");
        let eq = &pg.ops_by_name["="];
        assert!(
            eq.iter()
                .any(|&i| pg.operators[i].left == 23 && pg.operators[i].right == 23)
        );
        assert_eq!(pg.operators[pg.op_by_oid[&96]].name, "=");
        assert_eq!(pg.casts[&(23, 20)].context, b'i');
        assert!(pg.procs_by_name["count"].len() >= 2);
        let ws = &pg.procs[pg.procs_by_name["concat_ws"][0]];
        assert!(!ws.takes(1, false) && ws.takes(2, false) && ws.takes(4, false));
        assert_eq!(&*ws.args_of(2, false), [25, ANY]);
        assert_eq!(&*ws.args_of(4, false), [25, ANY, ANY, ANY]);
        let path = &pg.procs[pg.procs_by_name["json_extract_path"][0]];
        assert_eq!([1, 2, 4].map(|n| path.takes(n, false)), [false, true, true]);
        assert_eq!([1, 2, 4].map(|n| path.takes(n, true)), [false, true, false]);
        assert_eq!(&*path.args_of(2, false), [114, 25]);
        assert_eq!(&*path.args_of(4, false), [114, 25, 25, 25]);
        assert_eq!(&*path.args_of(2, true), [114, 1009]);
        let changes = &pg.procs[pg.procs_by_name["pg_logical_slot_get_changes"][0]];
        let takes = |array| [2, 3, 4, 5].map(|n| changes.takes(n, array));
        assert_eq!(takes(false), [false, true, true, true]);
        assert_eq!(takes(true), [false, true, true, false]);
        assert_eq!(*changes.args_of(3, false), changes.args[..3]);
        assert!(pg.procs.iter().all(|p| !p.name.is_empty()));
        let interval = &pg.procs[pg.procs_by_name["make_interval"][0]];
        assert!(interval.takes(0, false) && interval.takes(7, false) && !interval.takes(8, false));
        assert_eq!(interval.args_of(2, false).len(), 2);
        assert_eq!(interval.arg_names[6], "secs");
        assert_eq!(interval.defaults[6], "0.0");
        assert_eq!(default_text("'NFC'::text"), Some("NFC"));
    }
}
