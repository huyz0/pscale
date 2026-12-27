//! Functions whose rows tell of the server, its sessions or its settings: those of `told.tsv`
//! and, of our own, `own_told.tsv`.

use std::sync::LazyLock;

use super::Args;
use crate::batch::Column;
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::eval::Env;
use crate::types::{Datum, Numeric, SqlType, TypeKind};

/// `pscale_index_suggestions`.
const SUGGESTIONS: u32 = 9204;
/// `pscale_unused_indexes`.
const UNUSED: u32 = 9206;

/// A row of one of them.
pub type Row = Vec<Datum>;

/// A function: what `pg_proc` says of it.
#[derive(Debug)]
struct Function {
    oid: u32,
    /// Whether a null argument leaves it without rows.
    strict: bool,
    args: Vec<TypeKind>,
    columns: Vec<(&'static str, SqlType)>,
}

fn function(line: &'static str) -> Option<Function> {
    let mut fields = line.split('\t');
    let oid = fields.next()?.parse().ok()?;
    let strict = fields.nth(1)? == "t";
    let kinds = |list: &str| {
        let each = list.split(',').filter(|t| !t.is_empty());
        let each = each.map(|t| TypeKind::of_oid(t.parse().ok()?));
        each.collect::<Option<Vec<_>>>()
    };
    let args = kinds(fields.nth(1)?)?;
    let names = fields.next()?.split(',');
    let types = kinds(fields.next()?)?.into_iter().map(SqlType::of);
    Some(Function {
        oid,
        strict,
        args,
        columns: names.zip(types).collect(),
    })
}

static ALL: LazyLock<Vec<Function>> = LazyLock::new(|| {
    // Those of our own have higher numbers.
    let lines = include_str!("told.tsv").lines();
    let own = include_str!("own_told.tsv").lines();
    lines.chain(own).filter_map(function).collect()
});

/// One of them.
#[derive(Clone, Copy, Debug)]
pub struct Told(&'static Function);

impl PartialEq for Told {
    fn eq(&self, other: &Told) -> bool {
        self.0.oid == other.0.oid
    }
}

impl Eq for Told {}

impl Told {
    pub(super) fn by_oid(oid: u32) -> Option<Told> {
        let at = ALL.binary_search_by_key(&oid, |f| f.oid).ok()?;
        ALL.get(at).map(Told)
    }

    pub(super) fn columns(self) -> &'static [(&'static str, SqlType)] {
        &self.0.columns
    }

    pub(super) fn takes(self, args: &[TypeKind]) -> bool {
        self.0.args == args
    }

    /// Whether it gives one record and no set.
    pub fn is_one(self) -> bool {
        matches!(self.0.oid, 1136 | 3195 | 6231)
    }

    pub(super) fn is_strict(self) -> bool {
        self.0.strict
    }

    /// Its rows, all at once: the longest have some hundreds.
    pub(super) fn rows(self, args: Args<'_>, env: &Env<'_>) -> Result<std::vec::IntoIter<Row>> {
        let given: Row = (0..args.columns.len()).map(|i| args.get(i)).collect();
        let rows = match self.0.oid {
            2084 => {
                let none = || ExecError::unsupported("settings without a session");
                env.session.ok_or_else(none)?.host()?.settings()?
            }
            SUGGESTIONS | UNUSED => {
                let none = || ExecError::unsupported("suggestions without a session");
                let host = env.session.ok_or_else(none)?.host()?;
                match self.0.oid {
                    UNUSED => host.unused_indexes()?,
                    _ => host.suggestions()?,
                }
            }
            // The words of the grammar, the extensions there are, and partitions.
            1686 | 3082 | 3083 | 3423 | 3425 => env.style.names.rows(self.0.oid, &given)?,
            // Counts that nobody keeps.
            _ if self.is_one() => {
                let columns = self.0.columns.iter();
                let mut row: Row = columns.map(|(_, t)| nothing(t.kind)).collect();
                // The subscription that was asked for.
                row.iter_mut().zip(given).for_each(|(to, arg)| *to = arg);
                vec![row]
            }
            3318 if let Some(Datum::Text(name)) = given.first()
                && !COMMANDS.iter().any(|c| c.eq_ignore_ascii_case(name)) =>
            {
                let e = format!("invalid command name: \"{name}\"");
                return Err(ExecError::new(SqlState::InvalidParameterValue, e));
            }
            // There is none of what they list: no files of settings or of who may
            // connect, publications, prepared transactions, or commands that tell how far they are.
            _ => Vec::new(),
        };
        Ok(rows.into_iter())
    }
}

/// What `pg_stat_get_progress_info` knows.
const COMMANDS: [&str; 6] = [
    "VACUUM",
    "ANALYZE",
    "CLUSTER",
    "CREATE INDEX",
    "BASEBACKUP",
    "COPY",
];

/// What stands for a count or a time that nobody kept.
fn nothing(kind: TypeKind) -> Datum {
    match kind {
        TypeKind::Int8 => Datum::Int8(0),
        TypeKind::Float8 => Datum::Float8(0.0),
        TypeKind::Numeric => Datum::Numeric(Numeric {
            mantissa: 0,
            scale: 0,
        }),
        _ => Datum::Null,
    }
}

/// Appends up to `room` of the `rest`.
pub(super) fn fill(
    rest: &mut std::vec::IntoIter<Row>,
    out: &mut [Column],
    room: usize,
) -> Result<usize> {
    let mut n = 0;
    for row in rest.take(room) {
        out.iter_mut().zip(&row).try_for_each(|(c, d)| c.push(d))?;
        n += 1;
    }
    Ok(n)
}
