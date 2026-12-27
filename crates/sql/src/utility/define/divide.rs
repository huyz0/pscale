//! `PARTITION BY` and `PARTITION OF` (`transformPartitionSpec`, `transformPartitionBound`).

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{PartitionBoundSpec, PartitionStrategy};
use pscale_exec::divide::{Share, divides};
use pscale_exec::types::TypeKind;

use super::Lies;
use super::{CreateTable, MAX_KEYS, NewTable, SYSTEM_COLUMNS, TableName, table_name};
use crate::bind::inner;
use crate::error::{SqlError, SqlResult, SqlState, char_position};
use crate::search::no_default_class;

/// Which rows a partition is to have, as written.
#[derive(Clone, Debug, PartialEq)]
pub struct Bound {
    spec: PartitionBoundSpec,
    /// Where it stands in the text, in characters from 1.
    pub position: Option<u32>,
}

impl Bound {
    pub(in crate::utility) fn new(spec: &PartitionBoundSpec, sql: &str) -> Bound {
        Bound {
            spec: spec.clone(),
            position: char_position(sql, spec.location),
        }
    }

    /// The share of a partition of a table that is divided by a hash.
    pub fn share(&self) -> SqlResult<Share> {
        let bad = |e: &str| SqlError::new(SqlState::INVALID_TABLE_DEFINITION, e);
        if self.spec.is_default {
            return Err(bad(
                "a hash-partitioned table may not have a default partition",
            ));
        }
        if self.spec.strategy != "h" {
            let mut e = bad("invalid bound specification for a hash partition");
            e.position = self.position;
            return Err(e);
        }
        let modulus = u32::try_from(self.spec.modulus).unwrap_or(0);
        if modulus == 0 {
            return Err(bad(
                "modulus for hash partition must be an integer value greater than zero",
            ));
        }
        let remainder = u32::try_from(self.spec.remainder).map_err(|_| {
            bad("remainder for hash partition must be an integer value greater than or equal to zero")
        })?;
        if remainder >= modulus {
            return Err(bad(
                "remainder for hash partition must be less than modulus",
            ));
        }
        Ok(Share { modulus, remainder })
    }
}

impl CreateTable {
    /// Whether it is written as a partition of another.
    pub fn is_partition(&self) -> bool {
        self.stmt.partbound.is_some()
    }

    /// The table that this one is to be a partition of, and its share.
    pub fn partition_of(&self) -> SqlResult<Option<(TableName, Bound)>> {
        let Some(bound) = &self.stmt.partbound else {
            return Ok(None);
        };
        let parent = self.stmt.inh_relations.first().and_then(inner);
        let Some(N::RangeVar(parent)) = parent else {
            return Err(SqlError::internal("a partition of nothing"));
        };
        let parent = table_name(&self.sql, Some(parent))?;
        Ok(Some((parent, Bound::new(bound, &self.sql))))
    }

    /// The group that a partition is to lie in, or what is not supported of its definition.
    pub fn read_partition(&self) -> SqlResult<Option<Lies>> {
        let mut refused = None;
        for (given, feature) in [
            (
                self.stmt.partspec.is_some(),
                "a partition that has partitions",
            ),
            (
                !self.stmt.table_elts.is_empty(),
                "PARTITION OF with columns or constraints of its own",
            ),
            (!self.stmt.tablespacename.is_empty(), "TABLESPACE"),
            (
                !self.stmt.access_method.is_empty(),
                "USING an access method",
            ),
        ] {
            if given {
                refused.get_or_insert(feature);
            }
        }
        let mut other = false;
        let lies = super::storage(&self.stmt.options, &mut |_| other = true)?;
        if other {
            refused.get_or_insert("this storage parameter");
        }
        refused.map_or(Ok(lies), |f| Err(SqlError::unsupported(f)))
    }
}

impl NewTable<'_> {
    /// The columns that the table is to be divided by, if it is (`ComputePartitionAttrs`).
    pub fn divided_by(&self) -> SqlResult<Option<Vec<usize>>> {
        let Some(spec) = &self.stmt.partspec else {
            return Ok(None);
        };
        match PartitionStrategy::try_from(spec.strategy) {
            Ok(PartitionStrategy::Hash) => {}
            Ok(PartitionStrategy::List) => {
                return Err(SqlError::unsupported("PARTITION BY LIST"));
            }
            _ => return Err(SqlError::unsupported("PARTITION BY RANGE")),
        }
        if spec.part_params.len() > MAX_KEYS {
            return Err(SqlError::new(
                SqlState::TOO_MANY_COLUMNS,
                format!("cannot partition using more than {MAX_KEYS} columns"),
            ));
        }
        let mut columns = Vec::with_capacity(spec.part_params.len());
        for p in &spec.part_params {
            let Some(N::PartitionElem(p)) = inner(p) else {
                return Err(SqlError::internal("a partition key without a column"));
            };
            let bad = |code, e| Err(SqlError::at(code, e, self.sql, p.location));
            if p.expr.is_some() {
                return Err(SqlError::unsupported("an expression in a partition key"));
            }
            let name = &p.name;
            let Some(at) = self.columns.iter().position(|c| *c.name == **name) else {
                if SYSTEM_COLUMNS.contains(&&**name) {
                    let e = format!("cannot use system column \"{name}\" in partition key");
                    return bad(SqlState::INVALID_OBJECT_DEFINITION, e);
                }
                let e = format!("column \"{name}\" named in partition key does not exist");
                return bad(SqlState::UNDEFINED_COLUMN, e);
            };
            if !p.collation.is_empty() {
                return Err(SqlError::unsupported("COLLATE in a partition key"));
            }
            if !p.opclass.is_empty() {
                return Err(SqlError::unsupported(
                    "an operator class in a partition key",
                ));
            }
            let ty = self.columns[at].ty.oid;
            if !TypeKind::of_oid(ty).is_some_and(divides) {
                return Err(match has_a_hash(ty) {
                    true => SqlError::unsupported("a partition key of this type"),
                    false => no_default_class(ty, "hash").with_hint(
                        "You must specify a hash operator class or define a default hash operator \
                         class for the data type.",
                    ),
                });
            }
            columns.push(at);
        }
        Ok(Some(columns))
    }
}

/// Whether Postgres divides by a type that [`divides`] refuses: `jsonb`, `oidvector`, and arrays.
fn has_a_hash(ty: crate::types::Oid) -> bool {
    let kind = TypeKind::of_oid(ty);
    kind.is_some_and(|k| {
        k.element().is_some() || matches!(k, TypeKind::Jsonb | TypeKind::OidVector)
    })
}
