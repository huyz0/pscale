//! How the values of each type are laid out.

use super::Values;
use crate::error::Result;
use crate::types::{SqlType, TypeKind};

impl Values {
    /// Empty values for a type, with room for `cap` rows.
    pub fn with_capacity(ty: SqlType, cap: usize) -> Result<Values> {
        Ok(match ty.kind {
            TypeKind::Bool => Values::Bool(Vec::with_capacity(cap)),
            TypeKind::Int2 => Values::I16(Vec::with_capacity(cap)),
            TypeKind::Int4 | TypeKind::Date => Values::I32(Vec::with_capacity(cap)),
            TypeKind::Int8
            | TypeKind::Time
            | TypeKind::Timestamp
            | TypeKind::TimestampTz
            | TypeKind::Macaddr
            | TypeKind::Macaddr8
            | TypeKind::Money
            | TypeKind::Char
            | TypeKind::Oid
            | TypeKind::Regproc
            | TypeKind::Regprocedure
            | TypeKind::Regoper
            | TypeKind::Regoperator
            | TypeKind::Regclass
            | TypeKind::Regtype
            | TypeKind::Regrole
            | TypeKind::Regnamespace
            | TypeKind::Regcollation
            | TypeKind::Regconfig
            | TypeKind::Regdictionary
            | TypeKind::Xid
            | TypeKind::Cid => Values::I64(Vec::with_capacity(cap)),
            TypeKind::Float4 => Values::F32(Vec::with_capacity(cap)),
            TypeKind::Uuid | TypeKind::TimeTz => Values::U128(Vec::with_capacity(cap)),
            TypeKind::Interval => Values::Interval(Vec::with_capacity(cap)),
            TypeKind::Float8 => Values::F64(Vec::with_capacity(cap)),
            TypeKind::Numeric => Values::Numeric(Vec::with_capacity(cap)),
            TypeKind::Text
            | TypeKind::Varchar
            | TypeKind::Name
            | TypeKind::Void
            | TypeKind::Bpchar
            | TypeKind::Bytea
            | TypeKind::Json
            | TypeKind::Jsonb
            | TypeKind::Inet
            | TypeKind::Cidr
            | TypeKind::JsonPath
            | TypeKind::Bit
            | TypeKind::Varbit
            | TypeKind::Vector
            | TypeKind::Tsvector
            | TypeKind::Tsquery
            | TypeKind::Int2Vector
            | TypeKind::OidVector
            | TypeKind::PgNodeTree
            | TypeKind::Bm25Query
            | TypeKind::AclItem
            | TypeKind::Record
            | TypeKind::Array(_) => {
                let mut offsets = Vec::with_capacity(cap + 1);
                offsets.push(0);
                Values::Bytes {
                    offsets,
                    data: Vec::new(),
                }
            }
        })
    }
}
