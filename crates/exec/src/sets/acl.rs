//! `aclexplode`: each right that a list of them gives.

use super::Args;
use crate::batch::Column;
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::eval::Env;
use crate::scalar::regs::read;
use crate::types::array::ArrayRef;
use crate::types::{Datum, SqlType, TypeKind};

pub(super) static COLUMNS: [(&str, SqlType); 4] = [
    ("grantor", SqlType::of(TypeKind::Oid)),
    ("grantee", SqlType::of(TypeKind::Oid)),
    ("privilege_type", SqlType::TEXT),
    ("is_grantable", SqlType::BOOL),
];

/// The rights by their letters, in the order of their bits.
const RIGHTS: [(u8, &str); 15] = [
    (b'a', "INSERT"),
    (b'r', "SELECT"),
    (b'w', "UPDATE"),
    (b'd', "DELETE"),
    (b'D', "TRUNCATE"),
    (b'x', "REFERENCES"),
    (b't', "TRIGGER"),
    (b'X', "EXECUTE"),
    (b'U', "USAGE"),
    (b'C', "CREATE"),
    (b'T', "TEMPORARY"),
    (b'c', "CONNECT"),
    (b's', "SET"),
    (b'A', "ALTER SYSTEM"),
    (b'm', "MAINTAIN"),
];

/// How far a list has come: its item, and the right of that.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct At {
    item: usize,
    right: usize,
}

/// Splits `role=rights/role`, where a name may be in quotes.
fn split(item: &str) -> Option<(&str, &str, &str)> {
    let mut quoted = false;
    let is_sign = |c: char| {
        quoted ^= c == '"';
        !quoted && c == '='
    };
    let (to, rest) = item.split_once(is_sign)?;
    let (rights, by) = rest.split_once('/')?;
    Some((to, rights, by))
}

/// The number of the role that `name` stands for; 0 for no name, which is everyone.
fn role(name: &str, env: &Env<'_>) -> Result<Datum> {
    match name {
        "" => Ok(Datum::Oid(0)),
        name => read(TypeKind::Regrole, name, &env.style.names).map(Datum::Oid),
    }
}

/// Appends up to `room` rows of the list in `args`.
pub(super) fn fill(
    at: &mut At,
    args: Args<'_>,
    out: &mut [Column],
    room: usize,
    env: &Env<'_>,
) -> Result<usize> {
    let items = ArrayRef::of(args.columns[0].values.bytes(args.row));
    let mut n = 0;
    while n < room && at.item < items.len() {
        let Some(Datum::Text(item)) = items.datums().nth(at.item) else {
            let e = "ACL arrays must not contain null values";
            return Err(ExecError::new(SqlState::Source("22004"), e));
        };
        let broken = || ExecError::new(SqlState::DataCorrupted, "a list of rights");
        let (to, rights, by) = split(&item).ok_or_else(broken)?;
        let (to, by) = (role(to, env)?, role(by, env)?);
        while n < room
            && let Some((letter, name)) = RIGHTS.get(at.right)
        {
            at.right += 1;
            let Some(given) = rights.bytes().position(|c| c == *letter) else {
                continue;
            };
            let gives = rights.as_bytes().get(given + 1) == Some(&b'*');
            let values = [&by, &to, &Datum::Text((*name).into()), &Datum::Bool(gives)];
            out.iter_mut()
                .zip(values)
                .try_for_each(|(c, d)| c.push(d))?;
            n += 1;
        }
        if at.right == RIGHTS.len() {
            *at = At {
                item: at.item + 1,
                right: 0,
            };
        }
    }
    Ok(n)
}
