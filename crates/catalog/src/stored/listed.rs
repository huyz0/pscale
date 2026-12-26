//! Columns as the catalog's rows list them: in one text, with commas between.

use pscale_exec::types::Datum;
use pscale_sql::IndexDef;

use super::text;

/// Ordinals as a column stores them.
pub(crate) fn ordinals(columns: &[usize]) -> Datum {
    let all: Vec<String> = columns.iter().map(usize::to_string).collect();
    text(&all.join(","))
}

/// The columns of an index, with their operator classes behind those that have one of another than
/// their type's: `1,2 text_pattern_ops`.
pub(crate) fn keys(index: &IndexDef) -> Datum {
    let class = |n: usize| index.classes.get(n).copied().flatten();
    let all = index
        .columns
        .iter()
        .enumerate()
        .map(|(n, c)| match class(n) {
            Some(class) => format!("{c} {class}"),
            None => c.to_string(),
        });
    text(&all.collect::<Vec<_>>().join(","))
}
