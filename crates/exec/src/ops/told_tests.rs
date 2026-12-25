//! What operators pass on to those below them, and that they start over without being built anew.

use std::sync::{Arc, Mutex};

use super::Append;
use crate::batch::{Batch, Column};
use crate::error::Result;
use crate::expr::{AggExpr, AggFunc, Bound, Exclude, Expr, Frame, FrameMode};
use crate::expr::{WindowFunc, WindowFunc::RowNumber};
use crate::memory::MemoryBudget;
use crate::ops::window::Window;
use crate::ops::{BoxedOp, Context, Cut, Operator, build, collect};
use crate::plan::{PhysicalPlan, SetCall, SortKey};
use crate::scalar::eval::Env;
use crate::sets::SetFunc;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, Schema, SqlType, TypeKind};

/// Has no rows, and notes what it is told.
struct Told {
    name: &'static str,
    schema: Arc<Schema>,
    notes: Arc<Mutex<Vec<String>>>,
}

impl Told {
    fn note(&self, what: String) {
        let mut notes = self.notes.lock().unwrap();
        notes.push(format!("{} {what}", self.name));
    }
}

impl Operator for Told {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }
    fn next(&mut self, _: &Context<'_>, _: &mut Batch) -> Result<bool> {
        Ok(false)
    }
    fn rest(&mut self) {
        self.note("rest".into());
    }
    fn expect(&mut self, rows: usize) {
        self.note(format!("expect {rows}"));
    }
    fn all(&mut self) {
        self.note("all".into());
    }
    fn bound(&mut self, rows: u64) {
        self.note(format!("bound {rows}"));
    }
    fn cut(&mut self, cut: Cut) {
        self.note(format!("cut {}", cut.column));
    }
    fn fields(&mut self, column: usize, names: Vec<Expr>) {
        self.note(format!("fields {column} {}", names.len()));
    }
}

type Notes = Arc<Mutex<Vec<String>>>;

/// An operator of `n` columns.
fn told(name: &'static str, n: usize, notes: &Notes) -> BoxedOp {
    Box::new(Told {
        name,
        schema: Arc::new(vec![Field::new("x", SqlType::JSONB, true); n]),
        notes: Arc::clone(notes),
    })
}

/// What was noted since.
fn since(notes: &Notes) -> Vec<String> {
    std::mem::take(&mut *notes.lock().unwrap())
}

fn key(column: usize) -> SortKey {
    SortKey::asc(Expr::col(column))
}

#[test]
fn an_append_tells_every_input() {
    let notes = Notes::default();
    let inputs = vec![told("a", 1, &notes), told("b", 1, &notes)];
    let mut op = Append::new(inputs, vec![Field::new("x", SqlType::JSONB, true)], false);
    // Only the one that is read has something to let go of.
    op.rest();
    assert_eq!(since(&notes), ["a rest"]);
    op.expect(3);
    op.all();
    op.bound(4);
    assert_eq!(
        since(&notes),
        [
            "a expect 3",
            "b expect 3",
            "a all",
            "b all",
            "a bound 4",
            "b bound 4"
        ]
    );
    op.cut(Cut {
        column: 0,
        key: key(0),
        last: Column::from_datums(SqlType::INT8, &[Datum::Int8(1)]).unwrap(),
    });
    op.fields(0, vec![Expr::lit(Datum::Text("k".into()))]);
    assert_eq!(
        since(&notes),
        ["a cut 0", "b cut 0", "a fields 0 1", "b fields 0 1"]
    );
}

fn frame() -> Frame {
    Frame {
        mode: FrameMode::Range,
        start: Bound::First,
        end: Bound::Current,
        exclude: Exclude::Nothing,
    }
}

#[test]
fn a_window_passes_on_the_fields_of_columns_it_does_not_read() {
    let notes = Notes::default();
    let count = WindowFunc::Agg(AggExpr::new(AggFunc::Count, Some(Expr::col(3))));
    let budget = MemoryBudget::new(1 << 20);
    let schema = vec![Field::new("x", SqlType::JSONB, true); 6];
    let mut op = Window::new(
        told("a", 5, &notes),
        &[0],
        &[key(1)],
        &frame(),
        vec![count],
        schema,
        &budget,
    );
    op.rest();
    assert_eq!(since(&notes), ["a rest"]);
    // Of the partition, the order, an argument, one of its own, and two that are not read.
    for column in [0, 1, 3, 5, 2, 4] {
        op.fields(column, vec![Expr::lit(Datum::Text("k".into()))]);
    }
    assert_eq!(since(&notes), ["a fields 2 1", "a fields 4 1"]);
}

#[test]
fn operators_start_over() {
    let int = |v| Expr::lit(Datum::Int4(v));
    let values = PhysicalPlan::Values {
        schema: vec![Field::new("x", SqlType::INT4, true)],
        rows: (0..3_000).map(|v| vec![int(v % 7)]).collect(),
    };
    let expand = PhysicalPlan::Expand {
        input: Box::new(values.clone()),
        carry: vec![0],
        sets: vec![SetCall {
            func: SetFunc::Series(TypeKind::Int4),
            args: vec![int(1), Expr::col(0)],
            cols: vec![Field::new("y", SqlType::INT4, true)],
        }],
        ordinality: None,
        outer: false,
        on: None,
    };
    let window = PhysicalPlan::Window {
        input: Box::new(values.clone()),
        partition: vec![],
        order: vec![],
        frame: Box::new(frame()),
        calls: vec![(RowNumber, "n".into())],
    };
    let source = MemSource::new();
    let cx = Context {
        env: Env::default(),
        source: &source,
        interrupt: None,
    };
    let budget = MemoryBudget::new(1 << 24);
    for plan in [values, expand, window] {
        let mut op = build(&plan, &budget).unwrap();
        let all = |op: &mut BoxedOp| collect(op.as_mut(), &cx).unwrap();
        let first = all(&mut op);
        assert!(first.len() >= 3_000);
        assert!(op.again());
        // Also in the middle.
        assert!(op.next(&cx, &mut Batch::empty()).unwrap());
        assert!(op.again());
        assert_eq!(format!("{:?}", all(&mut op)), format!("{first:?}"));
    }
}
