//! Plans the executor cannot run yet fail at build with `0A000` (AC-76).

use super::ops::table;
use crate::error::SqlState;
use crate::expr::Expr;
use crate::memory::MemoryBudget;
use crate::ops::build;
use crate::plan::PhysicalPlan;
use crate::types::{Field, SqlType};

/// A plan the executor cannot run yet fails at build, before any row.
#[test]
fn unsupported_plans_fail_with_0a000_at_build() {
    let t = table(vec![
        Field::new("a", SqlType::INT4, false),
        Field::new("f", SqlType::of(crate::types::TypeKind::Interval), true),
    ]);
    let b = MemoryBudget::new(1 << 20);
    let scan = PhysicalPlan::SeqScan {
        table: t.clone(),
        projection: vec![0],
        filter: None,
    };
    assert_eq!(
        build(&scan, &b).err().map(|e| e.state),
        Some(SqlState::FeatureNotSupported)
    );
    let t2 = table(vec![Field::new("a", SqlType::INT4, false)]);
    let ok = PhysicalPlan::SeqScan {
        table: t2.clone(),
        projection: vec![0],
        filter: None,
    };
    let dml = [
        PhysicalPlan::Insert {
            table: t2.clone(),
            columns: vec![0],
            source: Box::new(ok.clone()),
            returning: vec![],
        },
        PhysicalPlan::Update {
            table: t2.clone(),
            assignments: vec![],
            source: Box::new(ok.clone()),
            returning: vec![],
        },
        PhysicalPlan::Delete {
            table: t2.clone(),
            source: Box::new(ok.clone()),
            returning: vec![],
        },
    ];
    for (plan, name) in dml.iter().zip(["Insert", "Update", "Delete"]) {
        let e = build(plan, &b).err().expect("refused");
        assert_eq!(e.state, SqlState::FeatureNotSupported);
        assert!(
            e.message.contains(&format!("plan node {name}")),
            "{}",
            e.message
        );
    }
    // A type the executor does not run, inside an expression whose result
    // it does: `WHERE NULL::real IS NULL`.
    let inner = PhysicalPlan::Filter {
        input: Box::new(ok.clone()),
        predicate: Expr::null(SqlType::of(crate::types::TypeKind::Interval))
            .unary(crate::expr::UnaryOp::IsNull),
    };
    assert_eq!(
        build(&inner, &b).err().map(|e| e.state),
        Some(SqlState::FeatureNotSupported)
    );
    let cast = PhysicalPlan::Project {
        input: Box::new(ok),
        exprs: vec![(
            Expr::Cast {
                arg: Box::new(Expr::col(0)),
                to: SqlType::of(crate::types::TypeKind::Interval),
            },
            "x".into(),
        )],
    };
    assert_eq!(
        build(&cast, &b).err().map(|e| e.state),
        Some(SqlState::FeatureNotSupported)
    );
}
