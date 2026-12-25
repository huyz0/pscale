//! What the rows of `UPDATE ... FROM` and `DELETE ... USING` carry beside the table's columns, and
//! how one that changed is looked at again.

use pscale_exec::plan::{Joined, PhysicalPlan as P};

use super::PlanSettings;
use super::program::{BESIDE_ROW, CHANGED_ROW};
use super::tests::root;

fn joined(sql: &str) -> (P, Joined) {
    match root(sql, PlanSettings::default()).expect("plans") {
        P::Update { source, joined, .. } | P::Delete { source, joined, .. } => {
            (*source, *joined.expect("rows joined to others"))
        }
        other => panic!("no write: {other:?}"),
    }
}

/// The tables that `p` reads.
fn tables(p: &P) -> Vec<u64> {
    let own = match p {
        P::SeqScan { table, .. } | P::IndexScan { table, .. } => Some(table.id),
        _ => None,
    };
    let below = p.children().into_iter().flat_map(tables);
    own.into_iter().chain(below).collect()
}

#[test]
fn a_joined_row_carries_what_is_read_of_the_others() {
    let columns = |sql| {
        let (source, joined) = joined(sql);
        let rows = source.schema().expect("a schema");
        let again = joined
            .recheck
            .as_ref()
            .expect("looks again")
            .schema()
            .expect("a schema");
        assert_eq!(rows.len(), again.len(), "{sql}");
        let types = |of: &[pscale_exec::types::Field]| of.iter().map(|f| f.ty).collect::<Vec<_>>();
        assert_eq!(types(&rows), types(&again), "{sql}");
        let beside = rows.len() - joined.columns.len();
        assert_eq!(types(&rows[beside..]), types(&joined.columns), "{sql}");
        joined.columns.len()
    };
    // `u` is (x int, y text).
    assert_eq!(columns("update t set b = 1 from u"), 0);
    assert_eq!(columns("delete from t using u"), 0);
    assert_eq!(columns("update t set b = 1 from u where t.a = u.x"), 1);
    assert_eq!(
        columns("update t set b = length(u.y) from u where t.a = u.x"),
        2
    );
    assert_eq!(columns("delete from t using u where t.a = u.x"), 1);
    assert_eq!(
        columns("delete from t using u where t.a = u.x returning u.*"),
        2
    );
    // What joins the others to each other is not looked at again: their rows stay.
    let sql = "delete from t using u join u w on w.y = u.y where t.a = u.x";
    assert_eq!(columns(sql), 1);
}

#[test]
fn a_changed_row_is_looked_at_beside_the_rows_it_was_joined_to() {
    let sql = "update t set b = length(u.y) from u where t.a = u.x and t.b > 3";
    let (source, joined) = joined(sql);
    let mut read = tables(&joined.recheck.expect("looks again"));
    read.sort_unstable();
    assert_eq!(read, [u64::from(BESIDE_ROW), u64::from(CHANGED_ROW)]);
    assert!(tables(&source).iter().all(|t| !read.contains(t)));
}

#[test]
fn a_write_of_one_table_carries_nothing() {
    for sql in [
        "update t set b = 1 where a in (select x from u)",
        "delete from t where a = 1",
    ] {
        match root(sql, PlanSettings::default()).expect("plans") {
            P::Update { joined, .. } | P::Delete { joined, .. } => assert!(joined.is_none()),
            other => panic!("no write: {other:?}"),
        }
    }
}
