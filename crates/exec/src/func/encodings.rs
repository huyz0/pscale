//! The encodings Postgres knows by number and by name (`encnames.c`), and what is the same on every
//! server.

use super::kernel::{Arg, Int4, Text};
use super::{Entry, Run};
use crate::error::{ExecError, SqlState};
use crate::types::{Datum, TypeKind};

/// The encodings by their numbers, and what else they are called.
const ENCODINGS: [(&str, &str); 42] = [
    ("SQL_ASCII", ""),
    ("EUC_JP", ""),
    ("EUC_CN", ""),
    ("EUC_KR", ""),
    ("EUC_TW", ""),
    ("EUC_JIS_2004", ""),
    ("UTF8", "unicode"),
    ("MULE_INTERNAL", ""),
    ("LATIN1", "iso88591"),
    ("LATIN2", "iso88592"),
    ("LATIN3", "iso88593"),
    ("LATIN4", "iso88594"),
    ("LATIN5", "iso88599"),
    ("LATIN6", "iso885910"),
    ("LATIN7", "iso885913"),
    ("LATIN8", "iso885914"),
    ("LATIN9", "iso885915"),
    ("LATIN10", "iso885916"),
    ("WIN1256", "windows1256"),
    ("WIN1258", "abc tcvn tcvn5712 vscii windows1258"),
    ("WIN866", "alt windows866"),
    ("WIN874", "windows874"),
    ("KOI8R", "koi8"),
    ("WIN1251", "win windows1251"),
    ("WIN1252", "windows1252"),
    ("ISO_8859_5", ""),
    ("ISO_8859_6", ""),
    ("ISO_8859_7", ""),
    ("ISO_8859_8", ""),
    ("WIN1250", "windows1250"),
    ("WIN1253", "windows1253"),
    ("WIN1254", "windows1254"),
    ("WIN1255", "windows1255"),
    ("WIN1257", "windows1257"),
    ("KOI8U", ""),
    ("SJIS", "mskanji shiftjis win932 windows932"),
    ("BIG5", "win950 windows950"),
    ("GBK", "win936 windows936"),
    ("UHC", "win949 windows949"),
    ("GB18030", ""),
    ("JOHAB", ""),
    ("SHIFT_JIS_2004", ""),
];

/// `pg_encoding_to_char`: nothing for a number that no encoding has.
fn name(encoding: i32) -> &'static str {
    let at = usize::try_from(encoding).ok();
    at.and_then(|at| ENCODINGS.get(at)).map_or("", |e| e.0)
}

/// `pg_char_to_encoding`: -1 for a name that no encoding has. Only letters and digits count.
fn number(name: &[u8]) -> i32 {
    let clean = |s: &[u8]| -> Vec<u8> {
        let kept = s.iter().filter(|c| c.is_ascii_alphanumeric());
        kept.map(u8::to_ascii_lowercase).collect() // ALLOC: a name, 63 bytes
    };
    let wanted = clean(name);
    let is_it = |(name, others): &(&str, &str)| {
        clean(name.as_bytes()) == wanted || others.split(' ').any(|o| o.as_bytes() == wanted)
    };
    let found = ENCODINGS
        .iter()
        .position(is_it)
        .filter(|_| !wanted.is_empty());
    found.map_or(-1, |at| at as i32)
}

/// The number of the encoding `name`.
pub fn encoding_number(name: &str) -> Option<i32> {
    Some(number(name.as_bytes())).filter(|n| *n >= 0)
}

/// `pg_tablespace_location`: the two that are always there have none.
fn location(tablespace: u32) -> Result<Datum, ExecError> {
    match tablespace {
        0 | 1663 | 1664 => Ok(Datum::Text("".into())),
        _ => {
            let e = format!("tablespace with OID {tablespace} does not exist");
            Err(ExecError::new(SqlState::UndefinedObject, e))
        }
    }
}

/// `pg_encoding_max_length`: the bytes of the longest character.
fn longest(encoding: i32) -> Option<i32> {
    let (name, _) = ENCODINGS.get(usize::try_from(encoding).ok()?)?;
    Some(match *name {
        "EUC_TW" | "UTF8" | "MULE_INTERNAL" | "GB18030" => 4,
        "EUC_JP" | "EUC_CN" | "EUC_KR" | "EUC_JIS_2004" | "JOHAB" => 3,
        "SJIS" | "BIG5" | "GBK" | "UHC" | "SHIFT_JIS_2004" => 2,
        _ => 1,
    })
}

pub(super) static TABLE: &[Entry] = &[
    Entry {
        oid: 2319,
        name: "pg_encoding_max_length",
        args: &[TypeKind::Int4],
        ret: TypeKind::Int4,
        stable: false,
        run: Run::Row(|args, _| {
            let longest = longest(Int4::of(&args[0]));
            Ok(longest.map_or(Datum::Null, Datum::Int4))
        }),
    },
    Entry {
        oid: 1597,
        name: "pg_encoding_to_char",
        args: &[TypeKind::Int4],
        ret: TypeKind::Name,
        stable: true,
        run: Run::Row(|args, _| Ok(Datum::Text(name(Int4::of(&args[0])).into()))),
    },
    Entry {
        oid: 1264,
        name: "pg_char_to_encoding",
        args: &[TypeKind::Name],
        ret: TypeKind::Int4,
        stable: true,
        run: Run::Row(|args, _| Ok(Datum::Int4(number(Text::of(&args[0]))))),
    },
    Entry {
        oid: 3778,
        name: "pg_tablespace_location",
        args: &[TypeKind::Oid],
        ret: TypeKind::Text,
        stable: true,
        run: Run::Row(|args, _| match args[0] {
            Datum::Oid(v) => location(v),
            _ => Ok(Datum::Null),
        }),
    },
    // There are no temporary tables, and so no schemas for them.
    Entry {
        oid: 2854,
        name: "pg_my_temp_schema",
        args: &[],
        ret: TypeKind::Oid,
        stable: true,
        run: Run::Row(|_, _| Ok(Datum::Oid(0))),
    },
    Entry {
        oid: 2855,
        name: "pg_is_other_temp_schema",
        args: &[TypeKind::Oid],
        ret: TypeKind::Bool,
        stable: true,
        run: Run::Row(|_, _| Ok(Datum::Bool(false))),
    },
    // A node that answers has recovered.
    Entry {
        oid: 3810,
        name: "pg_is_in_recovery",
        args: &[],
        ret: TypeKind::Bool,
        stable: true,
        run: Run::Row(|_, _| Ok(Datum::Bool(false))),
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings_have_numbers_and_names() {
        for (at, (name_, _)) in ENCODINGS.iter().enumerate() {
            assert_eq!(name(at as i32), *name_);
            assert_eq!(number(name_.as_bytes()), at as i32, "{name_}");
        }
        assert_eq!((name(-1), name(42)), ("", ""));
        for (s, is) in [
            ("utf-8", 6),
            ("Unicode", 6),
            ("ISO 8859-1", 8),
            ("", -1),
            ("-", -1),
        ] {
            assert_eq!(number(s.as_bytes()), is, "{s}");
        }
    }

    #[test]
    fn a_tablespace_has_a_place_or_is_not_there() {
        assert_eq!(location(1663).unwrap(), Datum::Text("".into()));
        assert_eq!(location(5).unwrap_err().state, SqlState::UndefinedObject);
    }
}
