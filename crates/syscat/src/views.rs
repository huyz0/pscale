//! The system views, as Postgres defines them.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use pscale_sql::{ViewDef, ViewOptions};

use crate::files;
use crate::objects::{relations, schemas};
use crate::tsv::unescape;

type Views = BTreeMap<&'static str, BTreeMap<&'static str, Arc<ViewDef>>>;

/// The views of our own, which no catalog tells of: number, name and query.
const OWN: [(u32, &str, &str); 2] = [
    (
        9_205,
        "index_suggestions",
        "SELECT * FROM public.pscale_index_suggestions()",
    ),
    (
        9_207,
        "unused_indexes",
        "SELECT * FROM public.pscale_unused_indexes()",
    ),
];

/// The view of our own that is found as `name` in the schema `pscale`, unless the user has one there.
pub fn own_view(name: &str) -> Option<Arc<ViewDef>> {
    static VIEWS: OnceLock<Vec<Arc<ViewDef>>> = OnceLock::new();
    let view = |(id, name, query): &(u32, &str, &str)| {
        Arc::new(ViewDef {
            id: *id,
            schema: "pscale".to_string(),
            name: name.to_string(),
            query: (*query).into(),
            search_path: vec!["pg_catalog".to_string()],
            columns: Vec::new(),
            stood_for: Vec::new(),
            options: ViewOptions::default(),
        })
    };
    let all = VIEWS.get_or_init(|| OWN.iter().map(view).collect());
    all.iter().find(|v| v.name == name).cloned()
}

/// The system view `name` in `schema`.
pub fn view(schema: &str, name: &str) -> Option<Arc<ViewDef>> {
    static ALL: OnceLock<Views> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        let mut all = Views::new();
        let (f, rows) = files::rows("views");
        let [oid, definition, query] = ["oid", "definition", "query"].map(|c| f.column(c));
        for r in rows {
            let id = r.number(oid);
            let Some(o) = relations().get(id) else {
                continue;
            };
            let schema = schemas().get(o.schema).map_or("", |s| s.name);
            // What runs where Postgres's own text would not.
            let text = unescape(r.text(query)).or_else(|| unescape(r.text(definition)));
            let view = ViewDef {
                id,
                schema: schema.to_string(),
                name: o.name.to_string(),
                query: text.unwrap_or_default().into(),
                // Every other name has its schema.
                search_path: vec!["pg_catalog".to_string()],
                columns: Vec::new(),
                stood_for: Vec::new(),
                options: ViewOptions::default(),
            };
            all.entry(schema)
                .or_default()
                .insert(o.name, Arc::new(view));
        }
        all
    });
    all.get(schema)?.get(name).cloned()
}

/// Whether `name`, in `schema` or on the way of `search_path`, is a table that every database has, or
/// an index of one. `taken` tells whether another schema has the name.
pub fn is_built_in(
    schema: Option<&str>,
    name: &str,
    search_path: &[String],
    index: bool,
    taken: impl Fn(&str) -> bool,
) -> bool {
    let is = |schema: &str| {
        let found = relations().named(name);
        let mut here = found.filter(|r| schemas().get(r.schema).is_some_and(|s| s.name == schema));
        here.any(|r| {
            let is_table = crate::tables::by_id(r.oid.into()).is_some();
            is_table != index && view(schema, name).is_none()
        })
    };
    match schema {
        Some(s) => is(s),
        None => match search_path.iter().position(|s| s == "pg_catalog") {
            // Behind another schema it may be that one's.
            Some(at) => is("pg_catalog") && !search_path[..at].iter().any(|s| taken(s)),
            None => is("pg_catalog"),
        },
    }
}
