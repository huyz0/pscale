//! The kinds of types, and what `pg_type` says of each.

use crate::error::{ExecError, Result, SqlState};

/// Declares [`TypeKind`], and by it each kind's name without a modifier,
/// its OID, that of its array type (0 for none) and its `typlen`.
macro_rules! kinds {
    ($($(#[$doc:meta])* $kind:ident $name:literal $oid:literal $array:literal $len:literal;)*) => {
        /// A type's kind, without its modifier.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[non_exhaustive]
        pub enum TypeKind {
            $($(#[$doc])* $kind,)*
            /// An array, of any number of dimensions.
            Array(Elem),
        }

        /// The kind of an array's elements: any but an array.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct Elem(Scalar);

        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        enum Scalar {
            $($kind,)*
        }

        impl TypeKind {
            /// Every kind but the arrays, for tests and catalog listings.
            pub const ALL: [TypeKind; [$(Scalar::$kind),*].len()] = [$(TypeKind::$kind),*];

            /// The kind of its arrays, if it has any.
            pub const fn array(self) -> Option<TypeKind> {
                match self {
                    $(TypeKind::$kind if $array != 0 => {
                        Some(TypeKind::Array(Elem(Scalar::$kind)))
                    })*
                    _ => None,
                }
            }

            /// The kind of an array's elements.
            #[inline]
            pub const fn element(self) -> Option<TypeKind> {
                match self {
                    $(TypeKind::Array(Elem(Scalar::$kind)) => Some(TypeKind::$kind),)*
                    _ => None,
                }
            }

            /// The type's OID in Postgres 17's `pg_type`.
            pub const fn oid(self) -> u32 {
                match self {
                    $(TypeKind::$kind => $oid,
                    TypeKind::Array(Elem(Scalar::$kind)) => $array,)*
                }
            }

            /// The kind with this OID.
            pub const fn of_oid(oid: u32) -> Option<TypeKind> {
                match oid {
                    0 => None,
                    $($oid => Some(TypeKind::$kind),)*
                    $(_ if oid == $array => TypeKind::$kind.array(),)*
                    _ => None,
                }
            }

            /// `pg_type.typlen`: the fixed width in bytes, or -1 for a varlena.
            pub const fn typlen(self) -> i16 {
                match self {
                    $(TypeKind::$kind => $len,)*
                    TypeKind::Array(_) => -1,
                }
            }

            /// The name `format_type` prints without a modifier.
            pub const fn name(self) -> &'static str {
                match self {
                    $(TypeKind::$kind => $name,
                    TypeKind::Array(Elem(Scalar::$kind)) => concat!($name, "[]"),)*
                }
            }
        }
    };
}

kinds! {
    /// `boolean`.
    Bool "boolean" 16 1000 1;
    /// `smallint`.
    Int2 "smallint" 21 1005 2;
    /// `integer`.
    Int4 "integer" 23 1007 4;
    /// `bigint`.
    Int8 "bigint" 20 1016 8;
    /// `real`.
    Float4 "real" 700 1021 4;
    /// `double precision`.
    Float8 "double precision" 701 1022 8;
    /// `numeric`.
    Numeric "numeric" 1700 1231 -1;
    /// `text`.
    Text "text" 25 1009 -1;
    /// `character varying`.
    Varchar "character varying" 1043 1015 -1;
    /// `character` (blank-padded).
    Bpchar "character" 1042 1014 -1;
    /// `bytea`.
    Bytea "bytea" 17 1001 -1;
    /// `date`.
    Date "date" 1082 1182 4;
    /// `time without time zone`.
    Time "time without time zone" 1083 1183 8;
    /// `time with time zone`.
    TimeTz "time with time zone" 1266 1270 12;
    /// `timestamp without time zone`.
    Timestamp "timestamp without time zone" 1114 1115 8;
    /// `timestamp with time zone`.
    TimestampTz "timestamp with time zone" 1184 1185 8;
    /// `interval`.
    Interval "interval" 1186 1187 16;
    /// `uuid`.
    Uuid "uuid" 2950 2951 16;
    /// `json`.
    Json "json" 114 199 -1;
    /// `jsonb`.
    Jsonb "jsonb" 3802 3807 -1;
    /// `jsonpath`.
    JsonPath "jsonpath" 4072 4073 -1;
    /// `oid`.
    Oid "oid" 26 1028 4;
    /// `inet`.
    Inet "inet" 869 1041 -1;
    /// `cidr`.
    Cidr "cidr" 650 651 -1;
    /// `macaddr`.
    Macaddr "macaddr" 829 1040 6;
    /// `macaddr8`.
    Macaddr8 "macaddr8" 774 775 8;
    /// `bit`.
    Bit "bit" 1560 1561 -1;
    /// `bit varying`.
    Varbit "bit varying" 1562 1563 -1;
    /// `money`.
    Money "money" 790 791 8;
    /// `name`: a text of at most 63 bytes.
    Name "name" 19 1003 64;
    /// `"char"`: one byte.
    Char "\"char\"" 18 1002 1;
    /// `regproc`: a function's number, shown as its name.
    Regproc "regproc" 24 1008 4;
    /// `regprocedure`: likewise, with its arguments.
    Regprocedure "regprocedure" 2202 2207 4;
    /// `regoper`: an operator's.
    Regoper "regoper" 2203 2208 4;
    /// `regoperator`: likewise, with its operands.
    Regoperator "regoperator" 2204 2209 4;
    /// `regclass`: a relation's.
    Regclass "regclass" 2205 2210 4;
    /// `regtype`: a type's.
    Regtype "regtype" 2206 2211 4;
    /// `regrole`: a role's.
    Regrole "regrole" 4096 4097 4;
    /// `regnamespace`: a schema's.
    Regnamespace "regnamespace" 4089 4090 4;
    /// `regcollation`: a collation's.
    Regcollation "regcollation" 4191 4192 4;
    /// `regconfig`: a text search configuration's.
    Regconfig "regconfig" 3734 3735 4;
    /// `regdictionary`: a text search dictionary's.
    Regdictionary "regdictionary" 3769 3770 4;
    /// `xid`: a transaction's number.
    Xid "xid" 28 1011 4;
    /// `cid`: a command's number.
    Cid "cid" 29 1012 4;
    /// `int2vector`: an array of `smallint` from 0 on, with a text of its own.
    Int2Vector "int2vector" 22 1006 -1;
    /// `oidvector`: likewise of `oid`.
    OidVector "oidvector" 30 1013 -1;
    /// `pg_node_tree`: an expression as Postgres stores it, a text.
    PgNodeTree "pg_node_tree" 194 0 -1;
    /// `aclitem`: a privilege, as its text.
    AclItem "aclitem" 1033 1034 16;
    /// pgvector's `vector`, under an OID of pscale's own (OQ-82).
    Vector "vector" 9000 9001 -1;
    /// `tsvector`: the lexemes of a text.
    Tsvector "tsvector" 3614 3643 -1;
    /// `tsquery`: what a search looks for.
    Tsquery "tsquery" 3615 3645 -1;
    /// pg_textsearch's `bm25query`: the words to rank by, and of which index. Under an OID of pscale's own
    /// (OQ-93).
    Bm25Query "bm25query" 9002 0 -1;
    /// `record`: a row as a value.
    Record "record" 2249 2287 -1;
    /// `void`, what a function without a result returns: an empty string.
    Void "void" 2278 0 4;
}

impl TypeKind {
    /// Whether values of this kind can be compared: `json`, a text whose
    /// spelling is kept, and `jsonpath` have no equality.
    pub fn is_comparable(self) -> bool {
        let kind = self.element().unwrap_or(self);
        !matches!(kind, TypeKind::Json | TypeKind::JsonPath)
    }

    /// Whether values of this kind are lesser and greater too, and not only equal or not.
    pub fn is_ordered(self) -> bool {
        let kind = self.element().unwrap_or(self);
        self.is_comparable() && !matches!(kind, TypeKind::Xid | TypeKind::Cid | TypeKind::AclItem)
    }

    /// `42883` for what compares values of a kind that has no comparison, or
    /// arrays of them: `what` is the operator or function it lacks.
    pub(crate) fn need(self, what: &str) -> Result<()> {
        if self.is_comparable() {
            return Ok(());
        }
        Err(self.lacks(what))
    }

    /// The error that says so.
    pub(crate) fn lacks(self, what: &str) -> ExecError {
        let kind = self.element().unwrap_or(self);
        let message = format!("could not identify {what} for type {}", kind.name());
        ExecError::new(SqlState::UndefinedFunction, message)
    }

    /// Whether this names an object of the catalog: `regclass` and its like.
    pub const fn is_reg(self) -> bool {
        use TypeKind as K;
        matches!(
            self,
            K::Regproc
                | K::Regprocedure
                | K::Regoper
                | K::Regoperator
                | K::Regclass
                | K::Regtype
                | K::Regrole
                | K::Regnamespace
                | K::Regcollation
                | K::Regconfig
                | K::Regdictionary
        )
    }

    /// Whether values are numbers of four bytes without a sign: `oid`, those that name an
    /// object, `xid` and `cid`.
    pub const fn is_oid(self) -> bool {
        matches!(self, TypeKind::Oid | TypeKind::Xid | TypeKind::Cid) || self.is_reg()
    }

    /// The kind of the elements of `int2vector` and `oidvector`.
    pub const fn vector_element(self) -> Option<TypeKind> {
        match self {
            TypeKind::Int2Vector => Some(TypeKind::Int2),
            TypeKind::OidVector => Some(TypeKind::Oid),
            _ => None,
        }
    }

    /// Whether this is an array.
    #[inline]
    pub const fn is_array(self) -> bool {
        matches!(self, TypeKind::Array(_))
    }

    /// Integer kinds: `smallint`, `integer`, `bigint`.
    pub fn is_integer(self) -> bool {
        matches!(self, TypeKind::Int2 | TypeKind::Int4 | TypeKind::Int8)
    }

    /// Kinds with arithmetic: the integers, floats and `numeric`.
    pub fn is_numeric(self) -> bool {
        self.is_integer()
            || matches!(
                self,
                TypeKind::Float4 | TypeKind::Float8 | TypeKind::Numeric
            )
    }

    /// The string kinds whose values are text: `text`, `varchar`, `char(n)`, `name`.
    pub fn is_string(self) -> bool {
        matches!(
            self,
            TypeKind::Text | TypeKind::Varchar | TypeKind::Bpchar | TypeKind::Name
        )
    }
}

#[cfg(test)]
mod tests {
    use super::TypeKind;
    use crate::types::SqlType;

    #[test]
    fn every_kind_is_found_by_its_oid_and_through_its_array() {
        for k in TypeKind::ALL {
            assert_eq!(TypeKind::of_oid(k.oid()), Some(k));
            let Some(a) = k.array() else {
                assert!(matches!(
                    k,
                    TypeKind::Void | TypeKind::PgNodeTree | TypeKind::Bm25Query
                ));
                continue;
            };
            assert_eq!(TypeKind::of_oid(a.oid()), Some(a));
            assert_eq!((a.element(), a.array(), a.typlen()), (Some(k), None, -1));
            assert_eq!(a.name(), format!("{}[]", k.name()));
            assert!(a.is_array() && !k.is_array());
        }
        assert_eq!((TypeKind::of_oid(0), TypeKind::of_oid(705)), (None, None));
    }

    #[test]
    fn an_arrays_modifier_is_its_elements() {
        let array = |t: SqlType| SqlType {
            kind: t.kind.array().unwrap(),
            ..t
        };
        let shown = |t: SqlType| array(t).to_string();
        assert_eq!(shown(SqlType::varchar(3)), "character varying(3)[]");
        assert_eq!(shown(SqlType::numeric(5, 2)), "numeric(5,2)[]");
        assert_eq!(
            shown(SqlType::timestamp(3)),
            "timestamp(3) without time zone[]"
        );
        assert_eq!(shown(SqlType::BPCHAR), "bpchar[]");
        assert!(array(SqlType::bpchar(2)).has_length() && !array(SqlType::TEXT).has_length());
    }
}
