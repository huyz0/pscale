//! `pg_get_viewdef`.

use std::sync::Arc;

use std::sync::OnceLock;

use pscale_exec::error::{ExecError, Result, SqlState};
use pscale_exec::scalar::Style;
use pscale_exec::types::Datum;
use pscale_sql::{Layout, SqlError, Updatable, ViewDef, shown_view, updatable};

use super::{Texts, inner, recorded, text};
use crate::names::Path;
use crate::objects;
use crate::whole::Whole;

/// How the arguments behind the first want a view to be written.
fn layout(args: &[Datum]) -> Layout {
    match args {
        // Lines of no more than so many characters; below 0, one.
        [Datum::Int4(width)] => Layout {
            pretty: true,
            width: usize::try_from(*width).ok(),
        },
        _ => Layout {
            pretty: matches!(args, [Datum::Bool(true)]),
            width: Some(0),
        },
    }
}

/// The recorded text of a view of the system, if it is one and there is one in this layout.
pub(super) fn known(oid: u32, layout: Layout) -> Option<&'static str> {
    static PLAIN: OnceLock<Texts> = OnceLock::new();
    static PRETTY: OnceLock<Texts> = OnceLock::new();
    match layout {
        Layout {
            width: Some(0),
            pretty: true,
        } => recorded(("views", "pretty"), &PRETTY, oid),
        Layout {
            width: Some(0),
            pretty: false,
        } => recorded(("views", "definition"), &PLAIN, oid),
        _ => None,
    }
}

/// Why a view is not written: it may read what this server has not, as a `system` one that
/// cannot be bound does.
fn refused(e: SqlError, system: bool) -> ExecError {
    match e.code {
        _ if system => ExecError::unsupported(format_args!(
            "pg_get_viewdef in lines of this length for this system view ({})",
            e.message
        )),
        pscale_sql::SqlState::FEATURE_NOT_SUPPORTED => {
            ExecError::new(SqlState::FeatureNotSupported, e.message)
        }
        _ => inner(e),
    }
}

impl Path {
    /// The query of view `oid`, by `args` as those of `pg_get_viewdef` behind the first.
    pub(super) fn view(&self, oid: u32, args: &[Datum], style: &Style) -> Result<Datum> {
        let layout = layout(args);
        if let Some(known) = known(oid, layout) {
            return Ok(Datum::Text(known.into()));
        }
        let Some(seen) = self.directory.seen() else {
            return Ok(Datum::Null);
        };
        let system = || {
            let o = objects::relations().get(oid)?;
            crate::view(objects::schemas().get(o.schema)?.name, o.name)
        };
        let own = seen.stored_query(oid).cloned().map(Arc::new);
        let is_system = own.is_none();
        let Some(view) = own.or_else(system) else {
            return Ok(Datum::Null);
        };
        if is_system && &*view.schema == "information_schema" {
            let e =
                "pg_get_viewdef in lines of this length for this system view (it casts to domains)";
            return Err(ExecError::unsupported(e));
        }
        let schemas = self.schemas();
        let path = schemas
            .iter()
            .filter_map(|&s| self.directory.schema_name(s));
        let path: Vec<_> = path.collect();
        let write = |view: &ViewDef| shown_view(&Whole(&seen), view, &path, style, layout);
        Ok(text(write(&view).map_err(|e| refused(e, is_system))?))
    }
}

impl Path {
    /// What is done to the rows of the database's own view `oid`, or of its column at `column`.
    pub(super) fn updatable(&self, oid: u32, column: Option<usize>) -> Result<Updatable> {
        let Some(seen) = self.directory.seen() else {
            return Ok(Updatable::default());
        };
        let Some(view) = seen.view_with(oid) else {
            return Ok(Updatable::default());
        };
        let column = column.map(|c| vec![c]);
        updatable(&Whole(&seen), view, column).map_err(inner)
    }
}

#[cfg(test)]
mod tests {
    use pscale_catalog::Snapshot;

    use super::*;

    /// Postgres's own views: what it wrote of them, read and written back.
    #[test]
    fn the_views_of_the_system_are_written_as_postgres_does() {
        let none = Snapshot::of(1, []);
        let path = ["pg_catalog".to_string()];
        let mut same = 0;
        let all = objects::relations();
        for o in all.oids().filter_map(|oid| all.get(oid)) {
            let schema = objects::schemas().get(o.schema).map_or("", |s| s.name);
            let Some(view) = crate::view(schema, o.name) else {
                continue;
            };
            // Those of the other schema cast to its domains, and are refused.
            if schema != "pg_catalog" {
                continue;
            }
            for pretty in [false, true] {
                let layout = Layout {
                    pretty,
                    width: Some(0),
                };
                // Some read what this server has not.
                let shown = shown_view(&Whole(&none), &view, &path, &Style::DEFAULT, layout);
                if let Ok(text) = shown {
                    assert_eq!(Some(&*text), known(o.oid, layout), "{}", o.name);
                    same += 1;
                }
            }
        }
        assert!(same >= 22, "{same}");
    }
}
