//! `regclass` and its like (`regproc.c`), numbers of objects of the catalog that are read and
//! written as names, which the server that runs the session knows; and `int2vector` and
//! `oidvector` (`int.c`, `oid.c`), arrays written without braces.

use std::fmt;
use std::sync::Arc;

use super::array::is_space;
use super::bytes::parse_oid;
use super::text::{int_text, parse_int, plain_int};
use crate::error::{ExecError, Result, SqlState};
use crate::types::array::{ArrayRef, Dim, build};
use crate::types::{Datum, TypeKind};

/// What a session calls the objects of its catalog.
pub trait Names: Send + Sync {
    /// Appends what the object `oid` prints as, a `kind`; false if there is none.
    fn name(&self, kind: TypeKind, oid: u32, out: &mut String) -> bool;

    /// The object that `name`, neither `-` nor a number, stands for as a `kind`, or the error
    /// that there is none.
    fn find(&self, kind: TypeKind, name: &str) -> Result<u32>;
}

/// A session's names, or none.
#[derive(Clone, Default)]
pub struct Named(pub Option<Arc<dyn Names>>);

impl PartialEq for Named {
    fn eq(&self, other: &Named) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}

impl Eq for Named {}

impl fmt::Debug for Named {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let known = if self.0.is_some() { "Named" } else { "Unnamed" };
        f.write_str(known)
    }
}

/// `regclassout` and its like, `oidout`, `xidout` and `cidout`.
pub(crate) fn write(kind: TypeKind, oid: u32, names: &Named, out: &mut String) {
    let found = match &names.0 {
        _ if !kind.is_reg() => false,
        _ if oid == 0 => {
            out.push(match kind {
                TypeKind::Regoper | TypeKind::Regoperator => '0',
                _ => '-',
            });
            true
        }
        Some(names) => names.name(kind, oid, out),
        None => false,
    };
    if !found {
        out.push_str(int_text(oid.into(), &mut [0; 20]));
    }
}

/// `regclassin` and its like, `oidin`, `xidin` and `cidin`.
pub(crate) fn read(kind: TypeKind, s: &str, names: &Named) -> Result<u32> {
    if !kind.is_reg() {
        return parse_oid(s, kind.name());
    }
    let is_oper = matches!(kind, TypeKind::Regoper | TypeKind::Regoperator);
    if s == "-" && !is_oper {
        return Ok(0);
    }
    if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
        return parse_oid(s, "oid");
    }
    match &names.0 {
        Some(names) => names.find(kind, s),
        None => {
            let what = format!("a name as a {} outside a server", kind.name());
            Err(ExecError::unsupported(what))
        }
    }
}

/// `int2vectorout` and `oidvectorout`: appends the elements of the array that `b` holds.
pub(crate) fn write_vector(b: &[u8], out: &mut String) {
    let a = ArrayRef::of(b);
    for (i, d) in a.datums().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let v = match d {
            Datum::Int2(v) => v.into(),
            Datum::Oid(v) => v.into(),
            _ => 0,
        };
        out.push_str(int_text(v, &mut [0; 20]));
    }
}

/// `int2vectorin` and `oidvectorin`.
pub(crate) fn read_vector(kind: TypeKind, s: &str) -> Result<Datum> {
    let mut items = Vec::new();
    let mut rest = s.trim_start_matches(|c: char| c.is_ascii() && is_space(c as u8));
    while !rest.is_empty() {
        let end = rest.bytes().position(is_space).unwrap_or(rest.len());
        let (item, after) = rest.split_at(end);
        items.push(match kind {
            TypeKind::Int2Vector => Datum::Int2(int2(item, rest)?),
            _ => Datum::Oid(parse_oid(item, "oid")?),
        });
        rest = after.trim_start_matches(|c: char| c.is_ascii() && is_space(c as u8));
    }
    vector(kind, items)
}

/// The `int2vector` or `oidvector` of `items`, which are of its elements' kind.
pub fn vector(kind: TypeKind, items: Vec<Datum>) -> Result<Datum> {
    let element = kind.vector_element().unwrap_or(kind);
    let dims = [Dim {
        len: items.len() as i32,
        lower: 0,
    }];
    let dims = if items.is_empty() { &[][..] } else { &dims };
    let bytes = build(element, dims, |i| Ok::<_, ExecError>(items[i].clone()))?;
    Ok(Datum::Packed(kind, bytes))
}

/// One number of an `int2vector`, which stands at the start of `rest`.
fn int2(item: &str, rest: &str) -> Result<i16> {
    let v = match plain_int(item.as_bytes()) {
        Some(v) => v,
        None => parse_int(item, TypeKind::Int8).map_err(|_| {
            let e = format!("invalid input syntax for type smallint: \"{rest}\"");
            ExecError::new(SqlState::InvalidTextRepresentation, e)
        })?,
    };
    i16::try_from(v).map_err(|_| {
        let e = format!("value \"{rest}\" is out of range for type smallint");
        ExecError::new(SqlState::NumericValueOutOfRange, e)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scalar::ops::{cmp, output};
    use crate::scalar::{Style, cast::parse, eval::Env};
    use crate::types::SqlType;

    struct Two;

    impl Names for Two {
        fn name(&self, _: TypeKind, oid: u32, out: &mut String) -> bool {
            out.push_str(if oid == 2 { "two" } else { "" });
            oid == 2
        }
        fn find(&self, _: TypeKind, name: &str) -> Result<u32> {
            match name {
                "two" => Ok(2),
                _ => Err(ExecError::new(SqlState::UndefinedTable, name)),
            }
        }
    }

    #[test]
    fn a_number_is_read_and_written_by_its_name() {
        let names = Named(Some(Arc::new(Two)));
        let find = |kind, s| read(kind, s, &names).map_err(|e| e.message);
        let text = |kind, oid, names: &Named| {
            let mut out = String::new();
            write(kind, oid, names, &mut out);
            out
        };
        let class = TypeKind::Regclass;
        assert_eq!((find(class, "two"), find(class, "-")), (Ok(2), Ok(0)));
        assert_eq!(
            (find(class, "77"), find(class, "a")),
            (Ok(77), Err("a".into()))
        );
        assert_eq!(find(TypeKind::Regoper, "-"), Err("-".into()));
        assert_eq!(
            find(TypeKind::Xid, "two").unwrap_err(),
            "invalid input syntax for type xid: \"two\""
        );
        assert!(read(class, "two", &Named(None)).is_err());
        for (kind, oid, is) in [
            (class, 2, "two"),
            (class, 3, "3"),
            (class, 0, "-"),
            (TypeKind::Regoperator, 0, "0"),
            (TypeKind::Oid, 2, "2"),
        ] {
            assert_eq!(text(kind, oid, &names), is);
        }
        assert_eq!(text(class, 2, &Named(None)), "2");
        assert!(names == names.clone() && names != Named(None) && Named(None) == Named(None));
    }

    #[test]
    fn a_vector_of_numbers_is_read_written_and_ordered() {
        let style = Style::default();
        let env = Env::default();
        let read = |kind, s: &str| parse(s, SqlType::of(kind), &env);
        let vectors = ["", "9", "1 2", "1 10", "0 0 0"];
        let all = vectors.map(|v| read(TypeKind::OidVector, v).unwrap());
        for (v, s) in all.iter().zip(vectors) {
            let mut out = String::new();
            output(v, &style, &mut out);
            assert_eq!(out, s);
        }
        assert!(all.windows(2).all(|w| cmp(&w[0], &w[1]).is_lt()));
        let e = |s| read(TypeKind::Int2Vector, s).unwrap_err().message;
        assert_eq!(
            e("1 x 2"),
            "invalid input syntax for type smallint: \"x 2\""
        );
        assert_eq!(
            e("40000 1"),
            "value \"40000 1\" is out of range for type smallint"
        );
        assert!(read(TypeKind::Int2Vector, "\t-1\n 0x10 ").is_ok());
    }
}
