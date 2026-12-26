//! `ATTACH PARTITION` and `DETACH PARTITION`.

use super::*;

/// How a partition is detached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detached {
    /// In one transaction.
    Plain,
    /// `CONCURRENTLY`.
    Concurrently,
    /// `FINALIZE`: what is left of one that did not come to its end.
    Finalize,
}

/// [`step`] of one that attaches or detaches a partition.
pub(super) fn partition(
    c: &AlterTableCmd,
    ty: T,
    sql: &str,
) -> SqlResult<(Pass, &'static str, Action)> {
    let Some(N::PartitionCmd(p)) = c.def.as_deref().and_then(inner) else {
        return Err(refused());
    };
    let part = table_name(sql, p.name.as_ref())?;
    Ok(match ty {
        T::AtAttachPartition => {
            let bound = p.bound.as_ref().map(|b| Bound::new(b, sql));
            (Pass::Rest, "ATTACH PARTITION", Action::Attach(part, bound))
        }
        T::AtDetachPartitionFinalize => (
            Pass::Rest,
            "DETACH PARTITION ... FINALIZE",
            Action::Detach(part, Detached::Finalize),
        ),
        _ => {
            let how = match p.concurrent {
                true => Detached::Concurrently,
                false => Detached::Plain,
            };
            (Pass::Rest, "DETACH PARTITION", Action::Detach(part, how))
        }
    })
}
