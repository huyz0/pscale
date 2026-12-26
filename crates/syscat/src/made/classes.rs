//! The operator classes of indexes.

use std::sync::OnceLock;

use pscale_exec::types::TypeKind;

use crate::files;

/// An operator class (`pg_opclass`).
struct Class {
    oid: u32,
    method: u32,
    name: &'static str,
    takes: u32,
    default: bool,
}

/// `GetDefaultOpClass`, or the class called `name`.
pub(crate) fn class(method: u32, ty: u32, name: Option<&str>) -> u32 {
    static ALL: OnceLock<Vec<Class>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        let (f, rows) = files::rows("pg_opclass");
        let names = ["oid", "opcmethod", "opcname", "opcintype", "opcdefault"];
        let [oid, method, name, takes, default] = names.map(|c| f.column(c));
        rows.map(|r| Class {
            oid: r.number(oid),
            method: r.number(method),
            name: r.text(name),
            takes: r.number(takes),
            default: r.text(default) == "true",
        })
        .collect()
    });
    let of = |ty: u32| {
        let mut all = all.iter().filter(|c| c.method == method);
        all.find(|c| match name {
            Some(name) => c.name == name,
            None => c.default && c.takes == ty,
        })
    };
    // Types that are another's under a name of their own.
    let as_another = || match TypeKind::of_oid(ty)? {
        TypeKind::Varchar => of(25),
        TypeKind::Cidr => of(869),
        k if k.is_reg() => of(26),
        k if k.is_array() || k == TypeKind::Int2Vector => of(2277),
        _ => None,
    };
    of(ty).or_else(as_another).map_or(0, |c| c.oid)
}
