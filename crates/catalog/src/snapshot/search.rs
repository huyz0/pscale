//! Indexes for searches as the catalog has them.

use pscale_sql::search::{Holds, Method, Options, SearchIndex};

use crate::Error;
use crate::stored::{Cursor, corrupt};

/// Reads a row of [`SEARCHES`](crate::stored::SEARCHES) after its table's id.
pub(super) fn search_index(c: &mut Cursor, width: usize) -> Result<SearchIndex, Error> {
    let (id, name) = (c.id()?, c.text()?);
    let method = Method::named(&c.text()?).ok_or_else(corrupt)?;
    let (class, columns) = (c.text()?, c.ordinals(width)?);
    let options = Options::of_text(method, &c.text()?).ok_or_else(corrupt)?;
    Ok(SearchIndex {
        id,
        name,
        method,
        holds: Holds::of_class(&class, c.id_or_null()?).ok_or_else(corrupt)?,
        columns,
        options,
        moved: 0,
    })
}
