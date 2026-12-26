//! Plans the executor cannot run yet fail at build with `0A000` (AC-76).

use super::ops::table;
use crate::error::SqlState;
use crate::memory::MemoryBudget;
use crate::ops::build;
use crate::plan::PhysicalPlan;
use crate::types::{Field, SqlType};

/// A plan the executor cannot run yet fails at build, before any row.
#[test]
fn unsupported_plans_fail_with_0a000_at_build() {
    let b = MemoryBudget::new(1 << 20);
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
            check: None,
            conflict: None,
        },
        PhysicalPlan::Update {
            merge: None,
            table: t2.clone(),
            assignments: vec![],
            source: Box::new(ok.clone()),
            returning: vec![],
            check: None,
            joined: None,
        },
        PhysicalPlan::Delete {
            table: t2.clone(),
            source: Box::new(ok.clone()),
            returning: vec![],
            joined: None,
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
}
