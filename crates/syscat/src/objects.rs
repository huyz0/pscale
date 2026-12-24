//! The objects that every database has, by number and by name.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use crate::files;
use crate::tsv::{Row, Tsv};

/// The schema `pg_catalog`.
pub(crate) const PG_CATALOG: u32 = 11;
/// Whom every object belongs to, a database's one user.
pub(crate) const OWNER: u32 = 10;

/// An object: a relation, a type, a function, an operator or the like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Object {
    pub(crate) oid: u32,
    pub(crate) name: &'static str,
    pub(crate) schema: u32,
    /// The types of a function's arguments or an operator's operands. Of a type: the function that
    /// finds its elements, their type and the type of its arrays.
    pub(crate) args: &'static str,
}

impl Object {
    /// Its [`args`](Self::args) as numbers.
    pub(crate) fn arguments(&self) -> impl Iterator<Item = u32> {
        self.args.split_ascii_whitespace().flat_map(str::parse)
    }

    /// The type of the elements of a type that is an array (`IsTrueArrayType`), but for
    /// `int2vector` and `oidvector`, and that of its arrays; 0 for none.
    pub(crate) fn element_and_array(&self) -> (u32, u32) {
        /// `array_subscript_handler`.
        const OF_ARRAYS: u32 = 6179;
        let mut args = self.arguments();
        let [by, element, array] = [(); 3].map(|()| args.next().unwrap_or_default());
        let is_array = by == OF_ARRAYS && !matches!(self.oid, 22 | 30);
        (if is_array { element } else { 0 }, array)
    }
}

/// The objects of a kind.
pub(crate) struct Objects {
    /// By number.
    all: Vec<Object>,
    /// Where those of a name are in `all`.
    named: BTreeMap<&'static str, Vec<u32>>,
}

impl Objects {
    fn new(mut all: Vec<Object>) -> Objects {
        all.sort_by_key(|o| o.oid);
        let mut named: BTreeMap<_, Vec<u32>> = BTreeMap::new();
        for (i, o) in (0..).zip(&all) {
            named.entry(o.name).or_default().push(i);
        }
        Objects { all, named }
    }

    pub(crate) fn get(&self, oid: u32) -> Option<&Object> {
        let at = self.all.binary_search_by_key(&oid, |o| o.oid).ok()?;
        self.all.get(at)
    }

    /// The number of each.
    #[cfg(test)]
    pub(crate) fn oids(&self) -> impl Iterator<Item = u32> {
        self.all.iter().map(|o| o.oid)
    }

    pub(crate) fn named(&self, name: &str) -> impl Iterator<Item = &Object> {
        let at = self.named.get(name).into_iter().flatten();
        at.filter_map(|&i| self.all.get(i as usize))
    }
}

/// Declares each kind's objects: its file, and the columns of the name, the schema and the
/// arguments.
macro_rules! kinds {
    ($($(#[$doc:meta])* $kind:ident $file:literal $name:literal $schema:literal $args:expr;)*) => {
        $($(#[$doc])*
        pub(crate) fn $kind() -> &'static Objects {
            static ALL: OnceLock<Objects> = OnceLock::new();
            ALL.get_or_init(|| {
                let (file, rows) = files::rows($file);
                let args: Option<fn(Tsv, Row) -> &'static str> = $args;
                let [oid, name, schema] = ["oid", $name, $schema].map(|c| file.column(c));
                let object = |r: Row| Object {
                    oid: r.number(oid),
                    name: r.text(name),
                    schema: r.number(schema),
                    args: args.map_or("", |f| f(file, r)),
                };
                Objects::new(rows.map(object).collect())
            })
        })*
    };
}

kinds! {
    /// Tables, views and indexes.
    relations "pg_class" "relname" "relnamespace" None;
    types "pg_type" "typname" "typnamespace" Some(|f, r| r.several(f.column("typsubscript"), 3));
    functions "pg_proc" "proname" "pronamespace" Some(|f, r| r.text(f.column("proargtypes")));
    operators "pg_operator" "oprname" "oprnamespace" Some(|f, r| r.several(f.column("oprleft"), 2));
    collations "pg_collation" "collname" "collnamespace" None;
    /// Text search configurations.
    configs "pg_ts_config" "cfgname" "cfgnamespace" None;
    /// Text search dictionaries.
    dictionaries "pg_ts_dict" "dictname" "dictnamespace" None;
    /// Operator classes, whose names those of another access method may have too, as families'.
    classes "pg_opclass" "opcname" "opcnamespace" Some(|f, r| r.text(f.column("opcmethod")));
    families "pg_opfamily" "opfname" "opfnamespace" Some(|f, r| r.text(f.column("opfmethod")));
    conversions "pg_conversion" "conname" "connamespace" None;
    /// Text search parsers.
    parsers "pg_ts_parser" "prsname" "prsnamespace" None;
    /// Text search templates.
    templates "pg_ts_template" "tmplname" "tmplnamespace" None;
    /// The roles that every database has beside its user.
    roles "pg_authid" "rolname" "oid" None;
    schemas "pg_namespace" "nspname" "oid" None;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn objects_are_found_by_number_and_by_name() {
        let o = relations().get(1259).unwrap();
        assert_eq!((o.name, o.schema), ("pg_class", PG_CATALOG));
        assert_eq!(relations().named("pg_class").collect::<Vec<_>>(), [o]);
        assert_eq!(
            (relations().get(5), relations().named("x").count()),
            (None, 0)
        );
        assert!(functions().named("abs").count() > 1);
        assert_eq!(functions().get(1258).unwrap().args, "25 25");
        assert_eq!(operators().get(96).unwrap().args, "23\t23");
        assert_eq!(operators().get(558).unwrap().args, "0\t23");
        assert_eq!(schemas().get(2200).unwrap().name, "public");
        let elements = |oid| types().get(oid).unwrap().element_and_array();
        assert_eq!((elements(23), elements(1007)), ((0, 1007), (23, 0)));
        assert_eq!((elements(30), elements(9001)), ((0, 1013), (9000, 0)));
        for kind in [types, collations, configs, dictionaries] {
            assert!(!kind().all.is_empty());
        }
    }
}
