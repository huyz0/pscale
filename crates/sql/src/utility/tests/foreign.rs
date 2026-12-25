//! Foreign keys as written.

use super::*;
use crate::foreign::RefAction::{Cascade, NoAction, Restrict, SetDefault, SetNull};

fn keys(sql: &str) -> Vec<NewForeign> {
    match ok(sql) {
        Utility::CreateTable(c) => c.read().expect(sql).foreign,
        Utility::AlterTable(a) => { a.steps.into_iter() }
            .filter_map(|(_, s)| match s {
                Action::AddForeign(k) => Some(*k),
                _ => None,
            })
            .collect(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_foreign_key_says_what_it_refers_to_and_what_follows() {
    let all = keys(
        "create table c (a int references p, b int constraint n references s.p (x)
             on delete set default on update restrict deferrable,
         foreign key (a, b) references p (y, z) match full
             on delete set null (b) on update cascade initially deferred)",
    );
    let [plain, named, both] = &all[..] else {
        panic!("{all:?}")
    };
    assert_eq!((&plain.name, &*plain.columns), (&None, &["a".into()][..]));
    assert!(plain.of.schema.is_none() && plain.of.name == "p" && plain.keys.is_empty());
    assert_eq!((plain.on_delete, plain.on_update), (NoAction, NoAction));
    assert!(!plain.full && !plain.deferrable && !plain.deferred && !plain.not_valid);

    assert_eq!(named.name.as_deref(), Some("n"));
    assert_eq!(
        (named.of.schema.as_deref(), &*named.keys),
        (Some("s"), &["x".into()][..])
    );
    assert_eq!((named.on_delete, named.on_update), (SetDefault, Restrict));
    assert!(named.deferrable && !named.deferred);

    assert_eq!((both.columns.len(), &*both.set), (2, &["b".into()][..]));
    assert_eq!((both.on_delete, both.on_update), (SetNull, Cascade));
    assert!(both.full && both.deferrable && both.deferred);
}

#[test]
fn alter_table_adds_and_changes_foreign_keys() {
    let added = keys("alter table c add constraint k foreign key (a) references p not valid");
    assert!(added[0].not_valid && added[0].name.as_deref() == Some("k"));
    let Utility::AlterTable(a) = ok("alter table c alter constraint k initially deferred") else {
        panic!()
    };
    let changed = Action::AlterConstraint {
        name: "k".into(),
        deferrable: true,
        deferred: true,
    };
    assert_eq!(a.steps[0].1, changed);
}

#[test]
fn set_constraints_names_them_or_means_all() {
    let set = |sql: &str| match ok(sql) {
        Utility::SetConstraints(names, wait) => {
            let names: Vec<String> = names.iter().map(ToString::to_string).collect();
            (names, wait)
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(set("set constraints all deferred"), (vec![], true));
    let two = vec!["a".to_string(), "s.b".to_string()];
    assert_eq!(set("set constraints a, s.b immediate"), (two, false));
    assert_eq!(ok("set constraints all immediate").tag(), "SET CONSTRAINTS");
}
