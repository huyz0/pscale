//! The types' OIDs.

/// A Postgres type OID.
pub type Oid = u32;

/// `bool`.
pub const BOOL: Oid = 16;
/// `bytea`.
pub const BYTEA: Oid = 17;
/// `int8`.
pub const INT8: Oid = 20;
/// `int2`.
pub const INT2: Oid = 21;
/// `int4`.
pub const INT4: Oid = 23;
/// `text`.
pub const TEXT: Oid = 25;
/// `oid`.
pub const OID: Oid = 26;
/// `float4`.
pub const FLOAT4: Oid = 700;
/// `float8`.
pub const FLOAT8: Oid = 701;
/// `unknown`: an untyped string literal or parameter before resolution.
pub const UNKNOWN: Oid = 705;
/// `bpchar`, `character(n)`.
pub const BPCHAR: Oid = 1042;
/// `varchar`.
pub const VARCHAR: Oid = 1043;
/// `date`.
pub const DATE: Oid = 1082;
/// `timestamp`.
pub const TIMESTAMP: Oid = 1114;
/// `timestamptz`.
pub const TIMESTAMPTZ: Oid = 1184;
/// `time`.
pub const TIME: Oid = 1083;
/// `interval`.
pub const INTERVAL: Oid = 1186;
/// `timetz`.
pub const TIMETZ: Oid = 1266;
/// `numeric`.
pub const NUMERIC: Oid = 1700;
/// `uuid`.
pub const UUID: Oid = 2950;
/// `json`.
pub const JSON: Oid = 114;
/// `jsonb`.
pub const JSONB: Oid = 3802;
/// `bit`.
pub const BIT: Oid = 1560;
/// `varbit`.
pub const VARBIT: Oid = 1562;
/// `tsvector`.
pub const TSVECTOR: Oid = 3614;
/// `tsquery`.
pub const TSQUERY: Oid = 3615;
/// `cidr`.
pub const CIDR: Oid = 650;
/// `name`.
pub const NAME: Oid = 19;
/// `"char"`.
pub const CHAR: Oid = 18;
/// `money`.
pub const MONEY: Oid = 790;
/// `macaddr8`.
pub const MACADDR8: Oid = 774;
/// `macaddr`.
pub const MACADDR: Oid = 829;
/// `inet`.
pub const INET: Oid = 869;
/// `jsonpath`.
pub const JSONPATH: Oid = 4072;
/// pgvector's `vector`: pscale's own OID, the same in every database.
pub const VECTOR: Oid = crate::pgcat::EXTENSION;
/// pg_textsearch's `bm25query`, likewise.
pub const BM25QUERY: Oid = 9002;
/// `int2vector`.
pub const INT2VECTOR: Oid = 22;
/// `oidvector`.
pub const OIDVECTOR: Oid = 30;
/// `pg_node_tree`.
pub const PG_NODE_TREE: Oid = 194;
/// `aclitem`.
pub const ACLITEM: Oid = 1033;
/// `xid`.
pub const XID: Oid = 28;
/// `cid`.
pub const CID: Oid = 29;
/// `regclass`.
pub const REGCLASS: Oid = 2205;
/// `regtype`.
pub const REGTYPE: Oid = 2206;
/// `record`, a row whose fields the binder knows.
pub const RECORD: Oid = 2249;
/// `record[]`.
pub const RECORDARRAY: Oid = 2287;
/// `void`, what a function without a result returns.
pub const VOID: Oid = 2278;
/// The pseudo-type `anyarray`.
pub const ANYARRAY: Oid = 2277;
/// The pseudo-type `anycompatiblearray`.
pub const ANYCOMPATIBLEARRAY: Oid = 5078;
/// The pseudo-type `any` (`count(any)`).
pub const ANY: Oid = 2276;
