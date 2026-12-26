//! `regclass` and its like (`regproc.c`), numbers of objects of the catalog that are read and
//! written as names, which the server that runs the session knows; and `int2vector` and
//! `oidvector` (`int.c`, `oid.c`), arrays written without braces.

use std::fmt;
use std::sync::Arc;

use super::Style;
use super::array::is_space;
use super::bytes::{first_oid, parse_oid};
use super::text::int_text;
use crate::divide::Shares;
use crate::error::{ExecError, Result, SqlState};
use crate::sets::Row;
use crate::types::array::{ArrayRef, Dim, build, empty};
use crate::types::{Datum, TypeKind};

/// The number of `default`, the only text search parser there is.
pub const DEFAULT_PARSER: u32 = 3722;

/// How a table is divided.
#[derive(Clone, Debug)]
pub struct Divided {
    /// The kinds of the columns that tell the partition of a row.
    pub key: Vec<TypeKind>,
    /// Which rows each partition has.
    pub shares: Shares,
    /// The partitions' numbers, in the order of `shares`.
    pub parts: Vec<u32>,
}

/// What a session calls the objects of its catalog.
pub trait Names: Send + Sync {
    /// Appends what the object `oid` prints as, a `kind`; false if there is none.
    fn name(&self, kind: TypeKind, oid: u32, out: &mut String) -> bool;

    /// The object that `name`, neither `-` nor a number, stands for as a `kind`, or the error
    /// that there is none.
    fn find(&self, kind: TypeKind, name: &str) -> Result<u32>;

    /// The text search parser that `name` stands for, or the error that there is none.
    fn parser(&self, name: &str) -> Result<u32>;

    /// The function `oid` of `pg_proc`, which says something of an object, over `args`; what it
    /// prints of values is in `style`.
    fn call(&self, oid: u32, args: &[Datum], style: &Style) -> Result<Datum>;

    /// How relation `oid` is divided into partitions; `None` if it is not, and an error if there is no
    /// such relation.
    fn divided(&self, oid: u32) -> Result<Option<Divided>> {
        Err(ExecError::unsupported(format!("partitions of {oid}")))
    }

    /// The rows of the function `oid`, which lists something of the catalog, over `args`, none of them null.
    fn rows(&self, oid: u32, args: &[Datum]) -> Result<Vec<Row>> {
        Err(ExecError::unsupported(format!(
            "function {oid} of {args:?}"
        )))
    }
}

/// A session's names, or none.
#[derive(Clone, Default)]
pub struct Named(pub Option<Arc<dyn Names>>);

impl Named {
    /// The text search parser of this name.
    pub(crate) fn parser(&self, name: &str) -> Result<u32> {
        match &self.0 {
            Some(names) => names.parser(name),
            None if name == "default" => Ok(DEFAULT_PARSER),
            None => Err(ExecError::unsupported("names of parsers outside a server")),
        }
    }

    /// The function `oid` of `pg_proc`, which says something of an object, over `args`.
    pub(crate) fn call(&self, oid: u32, args: &[Datum], style: &Style) -> Result<Datum> {
        match &self.0 {
            Some(names) => names.call(oid, args, style),
            None => Err(ExecError::unsupported("system catalogs without a session")),
        }
    }
}

impl Named {
    /// [`Names::divided`], or the error that relation `oid` is not.
    pub(crate) fn divided(&self, oid: u32) -> Result<Divided> {
        let found = match &self.0 {
            Some(names) => names.divided(oid)?,
            None => return Err(ExecError::unsupported("system catalogs without a session")),
        };
        found.ok_or_else(|| {
            let mut name = String::new();
            if let Some(names) = &self.0 {
                names.name(TypeKind::Regclass, oid, &mut name);
            }
            let name = name
                .rsplit('.')
                .next()
                .unwrap_or_default()
                .trim_matches('"');
            let e = format!("\"{name}\" is not a hash partitioned table");
            ExecError::new(SqlState::InvalidParameterValue, e)
        })
    }

    /// The rows of the function `oid`, which lists something of the catalog.
    pub(crate) fn rows(&self, oid: u32, args: &[Datum]) -> Result<Vec<Row>> {
        match &self.0 {
            Some(names) => names.rows(oid, args),
            None => Err(ExecError::unsupported("system catalogs without a session")),
        }
    }
}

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
    let mut rest = skip_space(s);
    while !rest.is_empty() {
        let (item, after) = match kind {
            TypeKind::Int2Vector => {
                let (v, after) = first_int2(rest)?;
                (Datum::Int2(v), after)
            }
            // Numbers need nothing between them, if the next one starts with a sign.
            _ => {
                let (v, after) = first_oid(rest, "oid")?;
                (Datum::Oid(v), after)
            }
        };
        items.push(item);
        rest = skip_space(after);
    }
    vector(kind, items)
}

fn skip_space(s: &str) -> &str {
    s.trim_start_matches(|c: char| c.is_ascii() && is_space(c as u8))
}

/// The `int2vector` or `oidvector` of `items`, which are of its elements' kind.
pub fn vector(kind: TypeKind, items: Vec<Datum>) -> Result<Datum> {
    let element = kind.vector_element().unwrap_or(kind);
    if items.is_empty() {
        return Ok(Datum::Packed(kind, empty(element, 0)));
    }
    let dims = [Dim {
        len: items.len() as i32,
        lower: 0,
    }];
    let bytes = build(element, &dims, |i| Ok::<_, ExecError>(items[i].clone()))?;
    Ok(Datum::Packed(kind, bytes))
}

/// The number that `s` begins with, and what is after it: `strtol` in base 10, which only a space
/// may end.
fn first_int2(s: &str) -> Result<(i16, &str)> {
    let digits = s.strip_prefix(['-', '+']).unwrap_or(s);
    let sign = s.len() - digits.len();
    let end = digits.bytes().position(|b| !b.is_ascii_digit());
    let end = sign + end.unwrap_or(digits.len());
    let error =
        |code, what: &str, tail: &str| ExecError::new(code, format!("{what} \"{s}\"{tail}"));
    let bad = || {
        let e = "invalid input syntax for type smallint:";
        error(SqlState::InvalidTextRepresentation, e, "")
    };
    if end == sign {
        return Err(bad());
    }
    let (number, after) = s.split_at(end);
    // Only one that is too long is no `i64`.
    let v = number
        .parse::<i64>()
        .ok()
        .and_then(|v| i16::try_from(v).ok());
    let v = v.ok_or_else(|| {
        let tail = " is out of range for type smallint";
        error(SqlState::NumericValueOutOfRange, "value", tail)
    })?;
    match after.is_empty() || after.starts_with(' ') {
        true => Ok((v, after)),
        false => Err(bad()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scalar::ops::{cmp, output};
    use crate::scalar::{Style, cast::parse, eval::Env, eval::eval_row};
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
        fn parser(&self, name: &str) -> Result<u32> {
            self.find(TypeKind::Oid, name)
        }
        fn call(&self, oid: u32, args: &[Datum], _: &Style) -> Result<Datum> {
            Ok(Datum::Text(format!("{oid} of {args:?}").into()))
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
    fn functions_that_say_something_of_objects_ask_the_session() {
        use crate::expr::Expr;
        use crate::testgen::call;
        let mut style = Style {
            names: Named(Some(Arc::new(Two))),
            ..Style::default()
        };
        let ask = |style: &Style, name, kinds: &[TypeKind], args: &[Datum]| {
            let col = |i| Expr::Column(i);
            let e = call(name, kinds, (0..args.len()).map(col).collect());
            let env = Env {
                style,
                ..Env::default()
            };
            eval_row(&e, args, &env)
        };
        let (oid, int4) = (Datum::Oid(5), Datum::Int4(1));
        let kinds = [TypeKind::Oid, TypeKind::Int4];
        for (name, n, args, answer) in [
            (
                "pg_table_is_visible",
                1,
                [&oid, &int4],
                Some("2079 of [Oid(5)]"),
            ),
            (
                "col_description",
                2,
                [&oid, &int4],
                Some("1216 of [Oid(5), Int4(1)]"),
            ),
            ("col_description", 2, [&oid, &Datum::Null], None),
            (
                "format_type",
                2,
                [&oid, &Datum::Null],
                Some("1081 of [Oid(5), Null]"),
            ),
        ] {
            let args = args.map(Datum::clone);
            let got = ask(&style, name, &kinds[..n], &args[..n]).unwrap();
            let is = answer.map_or(Datum::Null, |a| Datum::Text(a.into()));
            assert_eq!(got, is, "{name}");
        }
        style.names = Named(None);
        let e = ask(&style, "pg_table_is_visible", &kinds[..1], &[oid]).unwrap_err();
        assert_eq!(e.state, SqlState::FeatureNotSupported);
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
        assert_eq!(
            e("0x10"),
            "invalid input syntax for type smallint: \"0x10\""
        );
        assert_eq!(
            e("1\t2"),
            "invalid input syntax for type smallint: \"1\t2\""
        );
        assert_eq!(e("- 1"), "invalid input syntax for type smallint: \"- 1\"");
        let long = "99999999999999999999";
        assert!(e(long).contains("out of range"));
        assert!(read(TypeKind::Int2Vector, "\t-1 +2 \n 3 ").is_ok());
        let two = read(TypeKind::OidVector, "1-2").unwrap();
        assert_eq!(
            two,
            vector(
                TypeKind::OidVector,
                vec![Datum::Oid(1), Datum::Oid(u32::MAX - 1)]
            )
            .unwrap()
        );
        assert!(read(TypeKind::OidVector, "1a").is_err());
        // As `int2[]` are: the elements first.
        let [a, b] = ["1 2 3", "2"].map(|s| read(TypeKind::Int2Vector, s).unwrap());
        assert!(cmp(&a, &b).is_lt());
        let Datum::Packed(_, none) = read(TypeKind::Int2Vector, " ").unwrap() else {
            panic!("a vector");
        };
        let none = ArrayRef::of(&none);
        assert_eq!(
            (none.len(), none.dim(0)),
            (0, Some(Dim { len: 0, lower: 0 }))
        );
    }
}
