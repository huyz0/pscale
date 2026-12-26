//! The recorded tables by name.

use crate::tsv::{Row, Tsv};

/// Declares the files of each folder.
macro_rules! files {
    ($(#[$doc:meta] $f:ident $folder:literal: $($name:ident)*;)*) => {
        $(#[$doc]
        fn $f(name: &str) -> Tsv {
            match name {
                $(stringify!($name) => {
                    Tsv::new(include_str!(concat!("../", $folder, "/", stringify!($name), ".tsv")))
                })*
                _ => Tsv::EMPTY,
            }
        })*
    };
}

/// The rows that every database has in the system table `name`, and where their columns are:
/// Postgres's own, then pgvector's. None for one that has none.
pub(crate) fn rows(name: &str) -> (Tsv, impl Iterator<Item = Row> + use<>) {
    let file = recorded(name);
    (file, file.rows().chain(written(name).rows()))
}

/// Those of [`rows`] that extensions have, none in most tables.
pub(crate) fn of_extensions(name: &str) -> impl Iterator<Item = Row> + use<> {
    written(name).rows()
}

files! {
    /// What `COPY` wrote of a table.
    recorded "pg":
    checks defaults keywords pg_aggregate pg_am pg_amop pg_amproc pg_attribute pg_auth_members pg_authid pg_cast pg_class pg_collation pg_constraint
    pg_conversion pg_depend pg_description pg_extension pg_index pg_language pg_namespace pg_opclass
    pg_operator pg_opfamily pg_proc pg_range pg_rewrite pg_tablespace pg_ts_config pg_ts_config_map
    pg_ts_dict pg_ts_parser pg_ts_template pg_type rules sql_features sql_implementation_info sql_parts
    sql_sizing views;
    /// What was written by hand in the same form.
    written "own": pg_am pg_depend pg_extension pg_opclass pg_opfamily pg_type;
}
