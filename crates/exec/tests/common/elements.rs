//! What the array oracle fills arrays with.

use pscale_exec::types::TypeKind;

/// Elements of a kind as text, none of which needs quotes or has them.
pub fn elements(kind: TypeKind) -> [&'static str; 5] {
    match kind {
        TypeKind::Bool => ["t", "f", "t", "f", "t"],
        TypeKind::Int2 | TypeKind::Int4 | TypeKind::Int8 => ["1", "2", "-3", "10", "32767"],
        TypeKind::Oid => ["1", "2", "3", "10", "4294967295"],
        TypeKind::Float4 | TypeKind::Float8 => ["1.5", "-0", "0", "NaN", "-Infinity"],
        TypeKind::Numeric => ["1.50", "1.5", "-2", "NaN", "Infinity"],
        TypeKind::Text | TypeKind::Varchar => ["a", "B b", "é", "ab", "x%"],
        TypeKind::Bpchar => ["a", "a  ", "é", "ab", "x%"],
        TypeKind::Bytea => ["abc", "", "\\\\xff00", "ab", "b"],
        TypeKind::Uuid => [
            "00000000-0000-0000-0000-000000000001",
            "ffffffff-0000-0000-0000-000000000001",
            "00000000-0000-0000-0000-0000000000ff",
            "00000000-0000-0000-0000-000000000002",
            "80000000-0000-0000-0000-000000000001",
        ],
        TypeKind::Date => [
            "2024-02-29",
            "1999-12-31",
            "infinity",
            "0001-01-01",
            "2000-01-01",
        ],
        TypeKind::Time => ["00:00:00", "24:00:00", "12:34:56.7", "01:02:03", "04:05:06"],
        TypeKind::TimeTz => [
            "10:00:00+00",
            "12:00:00+02",
            "09:00:00-01",
            "24:00:00+00",
            "01:00:00+15",
        ],
        TypeKind::Timestamp => [
            "2024-02-29 01:02:03",
            "infinity",
            "-infinity",
            "1999-12-31 00:00:00",
            "2000-01-01 00:00:00.5",
        ],
        TypeKind::TimestampTz => [
            "2024-02-29 01:02:03+00",
            "infinity",
            "-infinity",
            "1999-12-31 00:00:00+00",
            "2000-01-01 00:00:00.5+00",
        ],
        TypeKind::Interval => ["1 mon", "30 days", "-1 day", "720:00:00", "infinity"],
        TypeKind::Jsonb => ["1", "1.0", "true", "[]", "null "],
        TypeKind::Inet => ["10.0.0.1", "10.0.0.0/8", "::1", "10.0.0.1/8", "0.0.0.0/0"],
        TypeKind::Cidr => [
            "10.0.0.1/32",
            "10.0.0.0/8",
            "::/0",
            "10.0.0.0/9",
            "0.0.0.0/0",
        ],
        TypeKind::Name => ["", "a", "B c", "é", "NULL"],
        TypeKind::Char => ["", "a", "Z", "\\\\200", " "],
        TypeKind::Money => ["0", "-1.5", "12345678.9", "$1,000", "-92233720368547758.08"],
        TypeKind::Macaddr => [
            "08:00:2b:01:02:03",
            "00:00:00:00:00:00",
            "ff:ff:ff:ff:ff:ff",
            "80:00:00:00:00:00",
            "00:00:00:00:00:01",
        ],
        TypeKind::Macaddr8 => [
            "08:00:2b:ff:fe:01:02:03",
            "00:00:00:00:00:00:00:00",
            "ff:ff:ff:ff:ff:ff:ff:ff",
            "80:00:00:00:00:00:00:00",
            "00:00:00:00:00:00:00:01",
        ],
        TypeKind::Bit | TypeKind::Varbit => ["", "0", "01", "00000000", "000000000"],
        other => unreachable!("no elements of {other:?}"),
    }
}
