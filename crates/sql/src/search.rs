//! Search indexes (`USING hnsw`, `USING ivfflat`): what `CREATE INDEX` says of one, checked as
//! pgvector checks it, and what the catalog keeps.

use crate::error::{SqlError, SqlResult, SqlState};
use crate::types::{Oid, SqlType, VECTOR, type_name};

/// How a search index finds its rows. Both of pgvector's methods are the same index here (OQ-63);
/// they differ in what a definition may say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// `hnsw`.
    Hnsw,
    /// `ivfflat`.
    Ivfflat,
}

/// What an index's rows are ordered by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metric {
    /// `<->`, the Euclidean distance.
    L2,
    /// `<#>`, the inner product, the largest first.
    InnerProduct,
    /// `<=>`, the cosine distance.
    Cosine,
}

/// A search index of a table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchIndex {
    /// Its id.
    pub id: u32,
    /// Its name.
    pub name: String,
    /// Its method.
    pub method: Method,
    /// What it orders by.
    pub metric: Metric,
    /// The indexed columns, by table ordinal.
    pub columns: Vec<usize>,
    /// The storage parameters given.
    pub options: Options,
}

/// The storage parameters that a definition gave, by name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options(Vec<(&'static str, i32)>);

/// One as written: what stands before its name, the name and the value.
pub(crate) type Written = (String, String, String);

/// `USING method` and what goes with it, as written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Using {
    pub(crate) method: String,
    /// The operator class of the first column, in parts.
    pub(crate) class: Vec<String>,
    /// `ASC/DESC` or `NULLS FIRST/LAST`, if the first column has one.
    pub(crate) order: Option<&'static str>,
    pub(crate) options: Vec<Written>,
}

/// pgvector's `HNSW_MAX_DIM` and `IVFFLAT_MAX_DIM`.
const MAX_DIMENSIONS: i32 = 2_000;

/// The most rows that `ef_construction` looks at if none is given, and the neighbours of a row.
const EF_CONSTRUCTION: i32 = 64;
const M: i32 = 16;

const METRICS: [(&str, Metric); 3] = [
    ("vector_l2_ops", Metric::L2),
    ("vector_ip_ops", Metric::InnerProduct),
    ("vector_cosine_ops", Metric::Cosine),
];

/// pgvector's other classes and the methods that have them.
const MISSING: [(&str, &str); 11] = [
    ("vector_l1_ops", "hnsw"),
    ("halfvec_l2_ops", "hnsw ivfflat"),
    ("halfvec_ip_ops", "hnsw ivfflat"),
    ("halfvec_cosine_ops", "hnsw ivfflat"),
    ("halfvec_l1_ops", "hnsw"),
    ("sparsevec_l2_ops", "hnsw"),
    ("sparsevec_ip_ops", "hnsw"),
    ("sparsevec_cosine_ops", "hnsw"),
    ("sparsevec_l1_ops", "hnsw"),
    ("bit_hamming_ops", "hnsw ivfflat"),
    ("bit_jaccard_ops", "hnsw"),
];

fn undefined(message: String) -> SqlError {
    SqlError::new(SqlState::UNDEFINED_OBJECT, message)
}

fn invalid(message: String) -> SqlError {
    SqlError::new(SqlState::INVALID_PARAMETER_VALUE, message)
}

impl Method {
    /// As `USING` names it.
    pub fn name(self) -> &'static str {
        match self {
            Method::Hnsw => "hnsw",
            Method::Ivfflat => "ivfflat",
        }
    }

    /// The method called `name`.
    pub fn named(name: &str) -> Option<Method> {
        [Method::Hnsw, Method::Ivfflat]
            .into_iter()
            .find(|m| m.name() == name)
    }

    /// Its parameters with their least and greatest values.
    fn parameters(self) -> &'static [(&'static str, i32, i32)] {
        match self {
            Method::Hnsw => &[("m", 2, 100), ("ef_construction", 4, 1_000)],
            Method::Ivfflat => &[("lists", 1, 32_768)],
        }
    }
}

impl Metric {
    /// The operator class that stands for it.
    pub fn class(self) -> &'static str {
        match self {
            Metric::L2 => METRICS[0].0,
            Metric::InnerProduct => METRICS[1].0,
            Metric::Cosine => METRICS[2].0,
        }
    }

    /// The metric of an operator class.
    pub fn of_class(name: &str) -> Option<Metric> {
        METRICS.iter().find(|(n, _)| *n == name).map(|(_, m)| *m)
    }
}

impl Options {
    /// A parameter's value, if it was given.
    pub fn get(&self, name: &str) -> Option<i32> {
        self.0.iter().find(|(n, _)| *n == name).map(|(_, v)| *v)
    }

    /// As the catalog keeps them: `m=16,ef_construction=64`.
    pub fn text(&self) -> String {
        let all: Vec<String> = self.0.iter().map(|(n, v)| format!("{n}={v}")).collect();
        all.join(",")
    }

    /// Reads what [`Options::text`] gave; `None` if it did not.
    pub fn of_text(method: Method, text: &str) -> Option<Options> {
        let one = |part: &str| {
            let (name, value) = part.split_once('=')?;
            let known = method.parameters().iter().find(|p| p.0 == name)?;
            Some((known.0, value.parse().ok()?))
        };
        text.split(',')
            .filter(|p| !p.is_empty())
            .map(one)
            .collect::<Option<_>>()
            .map(Options)
    }

    /// `transformRelOptions` and `parseRelOptions`.
    fn read(method: Method, written: &[Written]) -> SqlResult<Options> {
        if let Some((space, ..)) = written.iter().find(|w| !w.0.is_empty()) {
            let e = format!("unrecognized parameter namespace \"{space}\"");
            return Err(invalid(e));
        }
        let mut out = Options::default();
        for (_, name, value) in written {
            let known = method.parameters().iter().find(|p| p.0 == name);
            let Some(&(known, least, most)) = known else {
                return Err(invalid(format!("unrecognized parameter \"{name}\"")));
            };
            if out.get(known).is_some() {
                let e = format!("parameter \"{name}\" specified more than once");
                return Err(invalid(e));
            }
            let v = integer(value).ok_or_else(|| {
                invalid(format!(
                    "invalid value for integer option \"{name}\": {value}"
                ))
            })?;
            if !(least..=most).contains(&v) {
                let e = format!("value {value} out of bounds for option \"{name}\"");
                let valid = format!("Valid values are between \"{least}\" and \"{most}\".");
                return Err(invalid(e).with_detail(valid));
            }
            out.0.push((known, v));
        }
        Ok(out)
    }
}

/// `parse_int` without a unit: decimal, hexadecimal or octal, or a fraction, rounded.
fn integer(text: &str) -> Option<i32> {
    let text = text.trim_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r']);
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    let hex = digits.starts_with("0x") || digits.starts_with("0X");
    if digits.contains(['.', 'e', 'E']) && !hex {
        // Not what Rust reads besides: `inf`, `nan`.
        if !digits.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
            return None;
        }
        let v = text.parse::<f64>().ok()?.round_ties_even();
        let fits = (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&v);
        return fits.then_some(v as i32);
    }
    let (digits, radix) = match digits.as_bytes() {
        [b'0', b'x' | b'X', ..] => (&digits[2..], 16),
        [b'0', _, ..] => (&digits[1..], 8),
        _ => (digits, 10),
    };
    if digits.starts_with(['-', '+']) {
        return None;
    }
    let v = i64::from_str_radix(digits, radix).ok()?;
    i32::try_from(if text.starts_with('-') { -v } else { v }).ok()
}

impl Using {
    /// The method and the parameters, which `DefineIndex` checks before it looks for the `keys`
    /// columns.
    pub fn read(&self, unique: bool, keys: usize) -> SqlResult<(Method, Options)> {
        let name = &self.method;
        let method = match (Method::named(name), &**name) {
            (Some(m), _) => m,
            (_, "hash" | "gist" | "spgist" | "gin" | "brin") => {
                return Err(SqlError::unsupported(&format!("the access method {name}")));
            }
            _ => {
                return Err(undefined(format!(
                    "access method \"{name}\" does not exist"
                )));
            }
        };
        if unique {
            return Err(self.lacks("unique indexes"));
        }
        if keys > 1 {
            return Err(self.lacks("multicolumn indexes"));
        }
        Ok((method, Options::read(method, &self.options)?))
    }

    fn lacks(&self, what: &str) -> SqlError {
        let e = format!("access method \"{}\" does not support {what}", self.method);
        SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e)
    }

    /// What an index on a column of type `ty` is ordered by (`ResolveOpClass`), its class looked up
    /// on `path`.
    pub fn metric(&self, method: Method, ty: Oid, path: &[String]) -> SqlResult<Metric> {
        let name = method.name();
        let metric = match self.class.as_slice() {
            [] if method == Method::Ivfflat && ty == VECTOR => Metric::L2,
            [] => return Err(no_default_class(ty, name)),
            [.., class] => self.class(method, class, ty, path)?,
        };
        match self.order {
            Some(order) => Err(self.lacks(&format!("{order} options"))),
            None => Ok(metric),
        }
    }

    fn class(&self, method: Method, class: &str, ty: Oid, path: &[String]) -> SqlResult<Metric> {
        let schema = match self.class.as_slice() {
            [schema, _] => Some(&**schema),
            [_] => None,
            _ => return Err(SqlError::unsupported("a class name with its database")),
        };
        if let Some(s) = schema
            && !matches!(s, "public" | "pg_catalog" | "information_schema")
        {
            let e = format!("schema \"{s}\" does not exist");
            return Err(SqlError::new(SqlState::INVALID_SCHEMA_NAME, e));
        }
        let has = |(n, methods): &(&str, &str)| *n == class && methods.contains(method.name());
        let here = match schema {
            Some(s) => s == "public",
            None => path.iter().any(|s| s == "public"),
        };
        if here && MISSING.iter().any(has) {
            return Err(SqlError::unsupported(&format!(
                "the operator class {class}"
            )));
        }
        let Some(metric) = Metric::of_class(class).filter(|_| here) else {
            let (class, name) = (self.class.join("."), method.name());
            let e = format!("operator class \"{class}\" does not exist for access method");
            return Err(undefined(format!("{e} \"{name}\"")));
        };
        if ty != VECTOR {
            let e = format!(
                "operator class \"{}\" does not accept data type {}",
                self.class.join("."),
                type_name(ty)
            );
            return Err(SqlError::new(SqlState::DATATYPE_MISMATCH, e));
        }
        Ok(metric)
    }
}

/// `GetDefaultOpClass` finds none.
pub(crate) fn no_default_class(ty: Oid, method: &str) -> SqlError {
    undefined(format!(
        "data type {} has no default operator class for access method \"{method}\"",
        type_name(ty)
    ))
    .with_hint(
        "You must specify an operator class for the index or define a default operator class for \
         the data type.",
    )
}

/// What pgvector finds wrong once it begins to build an index on a column of type `ty`.
pub fn check_build(
    (method, metric): (Method, Metric),
    ty: SqlType,
    options: &Options,
) -> SqlResult<()> {
    if ty.typmod < 0 {
        return Err(invalid("column does not have dimensions".into()));
    }
    if ty.typmod > MAX_DIMENSIONS {
        let name = method.name();
        let e =
            format!("column cannot have more than {MAX_DIMENSIONS} dimensions for {name} index");
        return Err(SqlError::new(SqlState::PROGRAM_LIMIT_EXCEEDED, e));
    }
    // Its clusters are of directions there, and a line has two.
    if method == Method::Ivfflat && metric != Metric::L2 && ty.typmod == 1 {
        let e = "dimensions must be greater than one for this opclass";
        return Err(invalid(e.into()));
    }
    let given = |name, default| options.get(name).unwrap_or(default);
    if method == Method::Hnsw && given("ef_construction", EF_CONSTRUCTION) < 2 * given("m", M) {
        let e = "ef_construction must be greater than or equal to 2 * m";
        return Err(invalid(e.into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_parameter_is_read_as_postgres_reads_an_integer() {
        for (text, v) in [
            ("16", Some(16)),
            (" -3 ", Some(-3)),
            ("+4", Some(4)),
            ("0x1F", Some(31)),
            ("0x1e", Some(30)),
            ("0X1E", Some(30)),
            ("010", Some(8)),
            ("0", Some(0)),
            ("1.5", Some(2)),
            ("2.5", Some(2)),
            (".6", Some(1)),
            ("1e2", Some(100)),
            ("2147483647", Some(i32::MAX)),
            ("2147483648", None),
            ("3e9", None),
            ("-3e9", None),
            ("08", None),
            ("", None),
            ("-", None),
            ("--1", None),
            ("0x-1", None),
            ("inf", None),
            ("infinite", None),
            ("nan", None),
            ("true", None),
            ("16 kB", None),
        ] {
            assert_eq!(integer(text), v, "{text}");
        }
    }

    #[test]
    fn parameters_come_back_from_the_catalog() {
        let written = [("ef_construction", "100"), ("m", "8")]
            .map(|(n, v)| (String::new(), n.to_string(), v.to_string()));
        let o = Options::read(Method::Hnsw, &written).unwrap();
        assert_eq!(o.text(), "ef_construction=100,m=8");
        assert_eq!(Options::of_text(Method::Hnsw, &o.text()), Some(o));
        let none = Options::default();
        assert_eq!(Options::of_text(Method::Ivfflat, ""), Some(none));
        for bad in ["m=8", "lists", "lists=x"] {
            assert_eq!(Options::of_text(Method::Ivfflat, bad), None, "{bad}");
        }
        for m in [Metric::L2, Metric::InnerProduct, Metric::Cosine] {
            assert_eq!(Metric::of_class(m.class()), Some(m));
        }
    }
}
