//! Who may do what by default (`acl.c`).

use super::{Entry, Run};
use crate::error::{ExecError, SqlState};
use crate::scalar::regs::{Named, write};
use crate::types::array::{Dim, build};
use crate::types::{Datum, TypeKind};

/// The rights that all have to an object of the kind that a letter stands for, and those of its owner.
fn rights(kind: u8) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        b'c' => ("", ""),
        b'r' => ("", "arwdDxtm"),
        b's' => ("", "rwU"),
        b'd' => ("Tc", "CTc"),
        b'f' => ("X", "X"),
        b'l' | b'T' => ("U", "U"),
        b'L' => ("", "rw"),
        b'n' => ("", "UC"),
        b'p' => ("", "sA"),
        b't' => ("", "C"),
        b'F' | b'S' => ("", "U"),
        _ => return None,
    })
}

/// `acldefault`.
fn default(kind: u8, owner: u32, names: &Named) -> Result<Datum, ExecError> {
    let Some((all, own)) = rights(kind) else {
        let shown = char::from(kind);
        let e = format!("unrecognized object type abbreviation: {shown}");
        return Err(ExecError::new(SqlState::InternalError, e));
    };
    let mut by = String::new();
    match owner {
        0 => by.push('0'),
        _ => write(TypeKind::Regrole, owner, names, &mut by),
    }
    // Nobody in particular is no name.
    let to = if owner == 0 { "" } else { &by };
    let given = [("", all), (to, own)]
        .into_iter()
        .filter(|g| !g.1.is_empty());
    let mut each = given.map(|(to, rights)| format!("{to}={rights}/{by}"));
    let len = each.clone().count() as i32;
    let dims = [Dim { len, lower: 1 }];
    // Not without dimensions, though it prints so.
    let each = |_| Ok::<_, ExecError>(each.next().map_or(Datum::Null, |s| Datum::Text(s.into())));
    Ok(Datum::Array(build(TypeKind::AclItem, &dims, each)?))
}

pub(super) static TABLE: &[Entry] = &[Entry {
    oid: 3943,
    name: "acldefault",
    args: &[TypeKind::Char, TypeKind::Oid],
    ret: match TypeKind::AclItem.array() {
        Some(kind) => kind,
        None => TypeKind::AclItem,
    },
    stable: true,
    run: Run::Row(|args, env| match args {
        [Datum::Word(_, kind), Datum::Oid(owner)] => default(*kind as u8, *owner, &env.style.names),
        _ => Ok(Datum::Null),
    }),
}];
