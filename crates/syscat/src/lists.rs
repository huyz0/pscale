//! The functions that list what every database has: the words of the grammar and the extensions.

use pscale_exec::error::{ExecError, Result};
use pscale_exec::sets::Row;
use pscale_exec::types::{Datum, TypeKind};

use crate::files;
use crate::tsv::unescape;

fn text(s: &'static str) -> Datum {
    unescape(s).map_or(Datum::Null, |s| Datum::Text(s.into()))
}

/// The extensions there are, with their comments: every database has them.
const EXTENSIONS: [(&str, &str); 2] = [
    ("plpgsql", "PL/pgSQL procedural language"),
    (
        "vector",
        "vector data type and ivfflat and hnsw access methods",
    ),
];

/// Each of them: its name, version, whether it can be moved, its schema and its comment.
fn extensions() -> impl Iterator<Item = [Datum; 5]> {
    let (file, rows) = files::rows("pg_extension");
    let [name, version, moves] =
        ["extname", "extversion", "extrelocatable"].map(|c| file.column(c));
    rows.map(move |r| {
        let about = EXTENSIONS.iter().find(|e| e.0 == r.text(name));
        let is_free = matches!(r.text(moves), "t" | "true");
        let schema = if is_free {
            Datum::Null
        } else {
            text("pg_catalog")
        };
        [
            text(r.text(name)),
            text(r.text(version)),
            Datum::Bool(is_free),
            schema,
            about.map_or(Datum::Null, |e| text(e.1)),
        ]
    })
}

/// The rows of `pg_get_keywords`, `pg_available_extensions` or `pg_available_extension_versions`.
pub(crate) fn rows(oid: u32) -> Result<Vec<Row>> {
    match oid {
        1686 => {
            let (file, rows) = files::rows("keywords");
            let names = ["word", "catcode", "barelabel", "catdesc", "baredesc"];
            let at = names.map(|c| file.column(c));
            let row = |r: crate::tsv::Row| {
                let [word, code, bare, about, label] = at.map(|c| r.text(c));
                let code = code
                    .bytes()
                    .next()
                    .map_or(Datum::Null, |c| Datum::Word(TypeKind::Char, c.into()));
                let bare = Datum::Bool(bare == "t");
                vec![text(word), code, bare, text(about), text(label)]
            };
            Ok(rows.map(row).collect())
        }
        3082 => {
            let each = extensions().map(|[name, version, _, _, about]| vec![name, version, about]);
            Ok(each.collect())
        }
        3083 => {
            let each = extensions().map(|[name, version, moves, schema, about]| {
                let (superuser, trusted) = (Datum::Bool(true), moves == Datum::Bool(false));
                let trusted = Datum::Bool(trusted);
                vec![
                    name,
                    version,
                    superuser,
                    trusted,
                    moves,
                    schema,
                    Datum::Null,
                    about,
                ]
            });
            Ok(each.collect())
        }
        _ => Err(ExecError::unsupported(format!("function {oid}"))),
    }
}
