//! `CREATE VIEW` and what is done to one.

use super::*;
use crate::ViewOptions;

#[test]
fn a_view_is_made_changed_and_dropped() {
    let Utility::CreateView(v) = ok("create or replace view s.v (a) as select 1") else {
        panic!("a view");
    };
    assert!(v.or_replace);
    assert_eq!(v.name.to_string(), "s.v");
    let Utility::DropView(d) = ok("drop view if exists v, w cascade") else {
        panic!("views");
    };
    assert!(d.if_exists && d.cascade && d.names.len() == 2);
    for (sql, tag) in [
        ("create view v as select 1", "CREATE VIEW"),
        ("drop view v", "DROP VIEW"),
        ("alter view v owner to me", "ALTER VIEW"),
        ("alter view v set (security_barrier)", "ALTER VIEW"),
        ("alter view v rename a to b", "ALTER VIEW"),
    ] {
        assert_eq!(ok(sql).tag(), tag, "{sql}");
    }
}

#[test]
fn the_options_of_a_view_are_set_and_reset() {
    let options = |sql: &str| {
        let Utility::AlterTable(a) = ok(sql) else {
            panic!("{sql}");
        };
        match &a.steps[..] {
            [(Pass::Rest, Action::Options { options, reset })] => {
                (options.barrier, options.invoker, *reset)
            }
            other => panic!("{other:?}"),
        }
    };
    for (words, value) in [
        ("", Some(true)),
        ("= yes", Some(true)),
        ("= 'of'", Some(false)),
        ("= off", Some(false)),
        ("= 0", Some(false)),
    ] {
        let sql = format!("alter view v set (security_invoker {words})");
        assert_eq!(options(&sql), (None, value, false), "{sql}");
    }
    let sql = "alter view v reset (security_barrier, check_option, nope)";
    assert_eq!(options(sql), (Some(false), None, true));
    assert_eq!(ViewOptions::default().barrier, None);
    assert_eq!(
        ok("alter view v set (check_option = cascaded)").tag(),
        "ALTER VIEW"
    );
    assert_eq!(ok("alter view v alter a set default 1").tag(), "ALTER VIEW");
    for (options, code) in [
        ("set (security_barrier = 2.5)", "22023"),
        ("set (nope)", "22023"),
        ("set (check_option = nope)", "22023"),
        ("set (nowhere.security_barrier)", "22023"),
        ("reset (security_barrier = 1)", "42601"),
    ] {
        let sql = format!("alter view v {options}");
        assert_eq!(err(&sql).0, code, "{sql}");
    }
}
