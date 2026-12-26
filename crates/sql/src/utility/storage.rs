//! `CREATE TABLE ... WITH (...)`.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{DefElem, Node};

use super::group_number;
use crate::bind::inner;
use crate::error::{SqlError, SqlResult, SqlState};

/// Where the rows of a table are to lie.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lies {
    /// `pscale.group = n`: in that group.
    In(u64),
    /// `pscale.replicate = 'all_groups'`: in every group, a copy in each (decision OQ-103).
    Everywhere,
}

/// Reads `options`, and tells `refuse` of those not supported; returns where the rows are to lie, if any says so.
pub(super) fn storage(options: &[Node], refuse: &mut dyn FnMut(&str)) -> SqlResult<Option<Lies>> {
    let bad = |e| SqlError::new(SqlState::INVALID_PARAMETER_VALUE, e);
    let (mut group, mut replicate) = (None, None);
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
            ("pscale", "replicate") if replicate.is_some() => {
                let e = "parameter \"pscale.replicate\" specified more than once";
                return Err(bad(e));
            }
            ("pscale", "replicate") => {
                let value = word(d);
                let every = value.is_some_and(|v| v.eq_ignore_ascii_case("all_groups"));
                let e = "parameter \"pscale.replicate\" must be \"all_groups\"";
                replicate = Some(every.then_some(Lies::Everywhere).ok_or_else(|| bad(e))?);
            }
            _ => refuse("this storage parameter"),
        }
    }
    if group.is_some() && replicate.is_some() {
        let e = "parameters \"pscale.group\" and \"pscale.replicate\" cannot be used together";
        return Err(bad(e));
    }
    Ok(replicate.or(group.map(Lies::In)))
}

/// The value of an option that is a word or a string.
fn word(d: &DefElem) -> Option<&str> {
    match inner(d.arg.as_deref()?)? {
        N::String(s) => Some(&s.sval),
        N::TypeName(t) => match inner(t.names.last()?)? {
            N::String(s) => Some(&s.sval),
            _ => None,
        },
        _ => None,
    }
}
