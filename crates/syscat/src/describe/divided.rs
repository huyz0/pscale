//! How tables are divided, and which rows a partition has.

use pscale_catalog::Table;
use pscale_exec::divide::Share;
use pscale_exec::func::quote_ident;
use pscale_exec::scalar::regs::Divided;
use pscale_exec::sets::Row;
use pscale_exec::types::{Datum, TypeKind};
use pscale_exec::{ExecError, Result, SqlState};

use crate::names::Path;

pub(super) fn regclass(oid: u32) -> Datum {
    Datum::Word(TypeKind::Regclass, i64::from(oid))
}

impl Path {
    /// The columns that `table` is divided by, in quotes where they need them.
    fn divides(&self, table: u32) -> Option<String> {
        let seen = self.directory.seen()?;
        let t = seen.by_id(table)?;
        let columns = t.def.divided.as_ref()?.columns.iter();
        let names: Vec<_> = columns
            .map(|c| quote_ident(&t.def.columns[*c].name))
            .collect();
        Some(names.join(", "))
    }

    /// `pg_get_partkeydef`.
    pub(super) fn partition_key(&self, table: u32) -> Option<String> {
        Some(format!("HASH ({})", self.divides(table)?))
    }

    /// `pg_get_partition_constraintdef`.
    pub(super) fn partition_constraint(&self, table: u32) -> Option<String> {
        let seen = self.directory.seen()?;
        let part = seen.by_id(table)?.part.as_ref()?;
        let Share { modulus, remainder } = part.share;
        let (parent, key) = (part.parent, self.divides(part.parent)?);
        Some(format!(
            "satisfies_hash_partition('{parent}'::oid, {modulus}, {remainder}, {key})"
        ))
    }

    /// What table or index `oid` is a part of, and what the parts of it are, by their numbers, if it is a part
    /// or divided.
    fn family(&self, oid: u32) -> Option<(Option<u32>, Vec<u32>)> {
        let seen = self.directory.seen()?;
        let is_index =
            |t: &Table| t.primary_key_id == Some(oid) || t.indexes.iter().any(|i| i.id == oid);
        let t = match seen.by_id(oid) {
            Some(t) => t,
            None => seen.tables().find(|t| is_index(t))?,
        };
        let is_table = t.def.id == oid;
        let parent = t.part.as_ref().and_then(|p| match is_table {
            true => Some(p.parent),
            false => p.indexes.iter().find(|i| i.1 == oid).map(|i| i.0),
        });
        let parts = t.def.divided.iter().flat_map(|d| &d.parts);
        let mut parts: Vec<u32> = parts
            .filter_map(|id| match is_table {
                true => Some(*id),
                false => {
                    let links = &seen.by_id(*id)?.part.as_ref()?.indexes;
                    links.iter().find(|i| i.0 == oid).map(|i| i.1)
                }
            })
            .collect();
        parts.sort_unstable();
        let is_any = parent.is_some() || t.def.divided.is_some();
        is_any.then_some((parent, parts))
    }

    /// `pg_partition_root`. No partition is divided again.
    pub(super) fn divided_root(&self, oid: u32) -> Option<u32> {
        Some(self.family(oid)?.0.unwrap_or(oid))
    }

    /// `pg_partition_tree` and, as 3425, `pg_partition_ancestors`.
    pub(crate) fn partitions(&self, function: u32, of: u32) -> Vec<Row> {
        let Some((parent, parts)) = self.family(of) else {
            return Vec::new();
        };
        if function == 3425 {
            let all = std::iter::once(of).chain(parent);
            return all.map(|id| vec![regclass(id)]).collect();
        }
        let row = |id: u32, parent: Option<u32>, is_leaf: bool, level: i32| {
            let parent = parent.map_or(Datum::Null, regclass);
            vec![
                regclass(id),
                parent,
                Datum::Bool(is_leaf),
                Datum::Int4(level),
            ]
        };
        let own = row(of, parent, parent.is_some(), 0);
        let below = parts.iter().map(|id| row(*id, Some(of), true, 1));
        std::iter::once(own).chain(below).collect()
    }

    /// `Names::divided`.
    pub(crate) fn divided_by(&self, oid: u32) -> Result<Option<Divided>> {
        let seen = self.directory.seen();
        let table = seen.as_ref().and_then(|s| s.by_id(oid));
        let Some(t) = table else {
            // `relation_open`.
            return match self.directory.named_relation(oid, &[], |_, _, _| ()) {
                true => Ok(None),
                false => Err(ExecError::new(
                    SqlState::InternalError,
                    format!("could not open relation with OID {oid}"),
                )),
            };
        };
        let Some(d) = &t.def.divided else {
            return Ok(None);
        };
        let kinds = d.columns.iter().map(|c| {
            let ty = t.def.columns[*c].ty.oid;
            TypeKind::of_oid(ty).ok_or_else(|| ExecError::unsupported(format!("type {ty}")))
        });
        Ok(Some(Divided {
            key: kinds.collect::<Result<_>>()?,
            shares: d.shares.clone(),
            parts: d.parts.clone(),
        }))
    }
}
