//! What is not in `regs.txt` of pscale-gateway, which compares names with Postgres's.

use super::*;
use crate::objects::OWNER;

fn path(search_path: &[&str]) -> Path {
    let directory = Arc::new(Directory::new("db", "Ann"));
    let names: Vec<String> = search_path.iter().map(|s| s.to_string()).collect();
    Path::new(directory, &names)
}

fn text(p: &Path, kind: TypeKind, oid: u32) -> String {
    let mut out = String::new();
    p.name(kind, oid, &mut out);
    out
}

#[test]
fn every_object_is_found_by_the_name_it_prints_as() {
    for p in [path(&["public"]), path(&["information_schema", "public"])] {
        for (kind, all) in [
            (TypeKind::Regclass, objects::relations()),
            (TypeKind::Regtype, objects::types()),
            (TypeKind::Regprocedure, objects::functions()),
            (TypeKind::Regoperator, objects::operators()),
            (TypeKind::Regcollation, objects::collations()),
            (TypeKind::Regconfig, objects::configs()),
            (TypeKind::Regdictionary, objects::dictionaries()),
            (TypeKind::Regnamespace, objects::schemas()),
        ] {
            for oid in all.oids() {
                let name = text(&p, kind, oid);
                assert_eq!(p.find(kind, &name).ok(), Some(oid), "{kind:?} {name}");
            }
        }
    }
}

#[test]
fn a_database_has_one_role() {
    let p = path(&[]);
    assert_eq!(text(&p, TypeKind::Regrole, OWNER), "\"Ann\"");
    assert_eq!(text(&p, TypeKind::Regrole, 11), "");
    assert_eq!(p.find(TypeKind::Regrole, "\"Ann\"").ok(), Some(OWNER));
    assert!(p.find(TypeKind::Regrole, "ann").is_err());
}

#[test]
fn a_name_may_begin_with_the_database_it_is_in() {
    let p = path(&[]);
    let find = |kind, s| p.find(kind, s).map_err(|e| e.message);
    assert_eq!(find(TypeKind::Regclass, "db.pg_catalog.pg_class"), Ok(1259));
    assert_eq!(find(TypeKind::Regtype, "db.pg_catalog.int4"), Ok(23));
    let e = "cross-database references are not implemented: ";
    assert_eq!(find(TypeKind::Regtype, "a.b.c"), Err(format!("{e}a.b.c")));
    assert_eq!(
        find(TypeKind::Regclass, "a.b.c"),
        Err(format!("{e}\"a.b.c\""))
    );
    let e = "improper qualified name (too many dotted names): a.b.c.d";
    assert_eq!(find(TypeKind::Regproc, "a.b.c.d"), Err(e.into()));
}

#[test]
fn a_function_has_at_most_a_hundred_arguments() {
    let p = path(&[]);
    let call = |n| format!("f({})", vec!["int"; n].join(","));
    let e = |n| {
        p.find(TypeKind::Regprocedure, &call(n))
            .unwrap_err()
            .message
    };
    assert!(e(100).ends_with("does not exist"));
    assert_eq!(&*e(101), "too many arguments");
}

#[test]
fn a_parser_has_one_name() {
    let p = path(&[]);
    let find = |s| p.parser(s).map_err(|e| (e.state.code(), e.message));
    for s in [
        "default",
        " \"default\"",
        "Pg_Catalog.DEFAULT",
        "db.pg_catalog.default",
    ] {
        assert_eq!(find(s), Ok(3722), "{s}");
    }
    for (s, code) in [
        ("simple", "42704"),
        ("public.default", "42704"),
        ("x.default", "3F000"),
        ("x.pg_catalog.default", "0A000"),
        ("a.b.c.default", "42601"),
        ("a..default", "42602"),
    ] {
        assert_eq!(find(s).unwrap_err().0, code, "{s}");
    }
}
