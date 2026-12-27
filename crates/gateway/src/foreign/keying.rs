//! From the values of one row to the key of what a foreign key relates it to.

use pscale_catalog::{Table, key};
use pscale_exec::scalar::cast;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops::cmp;
use pscale_exec::types::{Datum, SqlType, TypeKind};
use pscale_sql::foreign::ForeignKey;

use crate::error::Result;
use crate::run::Statement;

/// One column of a key.
#[derive(Clone, Copy, Debug)]
struct Part {
    /// Its value's place among those at hand.
    from: usize,
    /// The types it changes between, if it does.
    cast: Option<(SqlType, SqlType)>,
}

/// How the key of a row in another table, or of an entry of an index there, is made of a row's values.
#[derive(Clone, Debug)]
pub(crate) struct Keying {
    table: u32,
    /// What the keys are under: an index, or a table's rows.
    under: u32,
    parts: Vec<Part>,
}

/// What a row's values say of its key in the other table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Look {
    /// One of them is null.
    Null,
    /// No row there can have it.
    Never,
    /// The key was written.
    Key,
}

/// Whether two types have the same values, told apart in the same way.
fn is_same(a: TypeKind, b: TypeKind) -> bool {
    let plain = |k| match k {
        TypeKind::Varchar => TypeKind::Text,
        k => k,
    };
    plain(a) == plain(b)
}

/// Whether a value of one of the types is equal to one of the other just if it is that value there. If
/// not, two values of the first may be one of the second.
fn is_direct(a: TypeKind, b: TypeKind) -> bool {
    use TypeKind::{
        Cidr, Date, Float4, Float8, Inet, Int2, Int4, Int8, Name, Numeric, Text, Timestamp,
    };
    let families: [&[TypeKind]; 5] = [
        &[Int2, Int4, Int8, Numeric],
        &[Float4, Float8],
        &[Text, Name],
        &[Date, Timestamp],
        &[Inet, Cidr],
    ];
    if [(a, b), (b, a)].contains(&(TypeKind::Varchar, Name)) {
        // A long one is cut to be a name.
        return false;
    }
    let a = if a == TypeKind::Varchar { Text } else { a };
    let b = if b == TypeKind::Varchar { Text } else { b };
    a == b || families.iter().any(|f| f.contains(&a) && f.contains(&b))
}

/// The type itself, without the length that a column gives it.
pub(crate) fn plain(ty: SqlType) -> SqlType {
    SqlType::of(ty.kind)
}

/// `v` as one of type `to`, none if no value of that type is equal to it.
pub(crate) fn converted(
    v: &Datum,
    (from, to): (SqlType, SqlType),
    env: &Env<'_>,
) -> Result<Option<Datum>> {
    if is_same(from.kind, to.kind) {
        return Ok(Some(v.clone()));
    }
    let there = cast(v, plain(to), env);
    if !is_direct(from.kind, to.kind) {
        return Ok(Some(there?));
    }
    // A smaller type may not have it, or only one that is near.
    let Ok(there) = there else {
        return Ok(None);
    };
    let back = cast(&there, plain(from), env);
    Ok(back.is_ok_and(|b| cmp(&b, v).is_eq()).then_some(there))
}

impl Keying {
    /// How `child`'s rows find those of `parent` that they refer to by `k`.
    pub(crate) fn to_parent(k: &ForeignKey, child: &Table, parent: &Table) -> Result<Keying> {
        let index = parent.indexes.iter().find(|i| i.id == k.index);
        let (under, columns) = match index {
            Some(i) => (i.stored_under(), &i.columns),
            None => (parent.rows.stored_under()?, &parent.rows.primary_key),
        };
        let parts = columns.iter().filter_map(|c| {
            let at = k.keys.iter().position(|key| key == c)?;
            let from = k.columns[at];
            let types = (child.rows.columns[from].ty, parent.rows.columns[*c].ty);
            Some(Part {
                from,
                cast: (!is_same(types.0.kind, types.1.kind)).then_some(types),
            })
        });
        Ok(Keying {
            table: parent.def.id,
            under,
            parts: parts.collect(),
        })
    }

    /// How a row of `parent` finds those of `child` that refer to it by `k`, given its values of the columns
    /// `of`: the beginning of their keys in an index, or of the rows'. None if there is no such index.
    pub(crate) fn to_child(
        k: &ForeignKey,
        child: &Table,
        parent: &Table,
        of: &[usize],
    ) -> Result<Option<Keying>> {
        let part = |c: &usize| {
            let at = k.columns.iter().position(|column| column == c)?;
            let key = k.keys[at];
            let types = (parent.rows.columns[key].ty, child.rows.columns[*c].ty);
            is_direct(types.0.kind, types.1.kind).then_some(Part {
                from: of.iter().position(|c| *c == key)?,
                cast: (!is_same(types.0.kind, types.1.kind)).then_some(types),
            })
        };
        let begins = |columns: &[usize]| {
            let first = columns.get(..k.columns.len())?;
            first.iter().map(part).collect::<Option<Vec<_>>>()
        };
        let index =
            { child.ready_indexes() }.find_map(|i| Some((i.stored_under(), begins(&i.columns)?)));
        let found = match index {
            Some(found) => Some(found),
            None => match begins(&child.rows.primary_key) {
                Some(parts) => Some((child.rows.stored_under()?, parts)),
                None => None,
            },
        };
        Ok(found.map(|(under, parts)| Keying {
            table: child.def.id,
            under,
            parts,
        }))
    }

    /// The key that a row of `parent` had, given its values of the columns `of`, as [`Keying::to_parent`]
    /// has it.
    pub(crate) fn own(k: &ForeignKey, parent: &Table, of: &[usize]) -> Result<Keying> {
        let index = parent.indexes.iter().find(|i| i.id == k.index);
        let (under, columns) = match index {
            Some(i) => (i.stored_under(), &i.columns),
            None => (parent.rows.stored_under()?, &parent.rows.primary_key),
        };
        let from = columns
            .iter()
            .filter_map(|c| of.iter().position(|o| o == c));
        Ok(Keying {
            table: parent.def.id,
            under,
            parts: from.map(|from| Part { from, cast: None }).collect(),
        })
    }

    /// Whether the keys are those of rows, not of an index's entries.
    pub(crate) fn is_of_rows(&self, table: &Table) -> bool {
        self.under == table.rows.heap
    }

    /// Writes the key that `row` has there over `out`.
    pub(crate) fn write(&self, st: &Statement, row: &[Datum], out: &mut Vec<u8>) -> Result<Look> {
        if self.parts.iter().any(|p| row[p.from].is_null()) {
            return Ok(Look::Null);
        }
        key::begin(out, st.db, self.table, self.under);
        for p in &self.parts {
            let v = &row[p.from];
            match p.cast {
                None => key::push(out, v)?,
                Some(types) => match converted(v, types, &st.env())? {
                    Some(v) => key::push(out, &v)?,
                    None => return Ok(Look::Never),
                },
            }
        }
        Ok(match out.len() <= key::MAX {
            true => Look::Key,
            false => Look::Never,
        })
    }
}

/// Whether the values of `columns` may be compared with keys of a referred row by the column itself.
pub(crate) fn is_direct_pair(from: SqlType, to: SqlType) -> bool {
    is_direct(from.kind, to.kind)
}
