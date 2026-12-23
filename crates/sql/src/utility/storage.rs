//! `CREATE TABLE ... WITH (...)`.

use pg_query::protobuf::Node;
use pg_query::protobuf::node::Node as N;

use super::group_number;
use crate::bind::inner;
use crate::error::{SqlError, SqlResult, SqlState};

/// Reads `options`, and tells `refuse` of those not supported; returns the group that is named.
pub(super) fn storage(options: &[Node], refuse: &mut dyn FnMut(&str)) -> SqlResult<Option<u64>> {
    let bad = |e| SqlError::new(SqlState::INVALID_PARAMETER_VALUE, e);
    let mut group = None;
    for n in options {
        let Some(N::DefElem(d)) = inner(n) else {
            continue;
        };
        match (&*d.defnamespace, &*d.defname) {
            // It leaves room in a Postgres page: pgbench writes it, and here it means nothing.
            ("", "fillfactor") => {}
            ("pscale", "group") if group.is_some() => {
                return Err(bad("parameter \"pscale.group\" specified more than once"));
            }
            ("pscale", "group") => {
                let n = group_number(d).ok_or_else(|| {
                    bad("parameter \"pscale.group\" must be the number of a group")
                })?;
                group = Some(n);
            }
            _ => refuse("this storage parameter"),
        }
    }
    Ok(group)
}
