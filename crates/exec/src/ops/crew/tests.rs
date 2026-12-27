//! When a query asks for help, and what may be done by others.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use super::*;
use crate::expr::BinaryOp;
use crate::func::Func;
use crate::interrupt::{Interrupt, Reason};
use crate::memory::MemoryBudget;
use crate::plan::JoinKind;
use crate::scalar::eval::eval_row;
use crate::testgen::source::MemSource;
use crate::testgen::suite;
use crate::types::{SqlType, TypeKind};

pub(in crate::ops) struct Cores(pub(in crate::ops) AtomicUsize);

impl Crew for Cores {
    fn idle(&self) -> usize {
        self.0.load(SeqCst)
    }
    fn call(&self, _: &Arc<dyn Help>, _: usize) {}
    fn dismiss(&self, _: &Arc<dyn Help>) {}
}

#[test]
fn a_query_asks_once_it_is_long_and_cores_stay_idle() {
    let cores = Arc::new(Cores(AtomicUsize::new(1)));
    let helpers = Helpers::new(Arc::clone(&cores) as _, 2);
    assert_eq!(format!("{helpers:?}"), "Helpers(2)");
    let mut slept = false;
    cores.sleep(&mut || slept = true);
    assert!(slept);
    let mut w = Watch::default();
    let asked = |w: &mut Watch, n: u32| (1..=n).find(|_| w.begins(&helpers));
    assert_eq!(asked(&mut w, 100), Some(12));
    // A scan that could not be cut then is asked again at four times that.
    assert_eq!(asked(&mut w, 100), Some(48 - 12));
    // A moment without an idle core begins the wait anew.
    let mut w = Watch::default();
    assert_eq!(asked(&mut w, 10), None);
    cores.0.store(0, SeqCst);
    assert_eq!(asked(&mut w, 20), None);
    cores.0.store(1, SeqCst);
    assert_eq!(asked(&mut w, 100), Some(4));
    // Nobody may help.
    let none = Helpers { most: 0, ..helpers };
    let mut w = Watch::default();
    assert!(!(0..100).any(|_| w.begins(&none)));
}

#[test]
fn only_what_is_the_same_everywhere_is_done_by_others() {
    let known = Known(vec![Some(Datum::Int4(7)), None]);
    let init = |index| Expr::InitRef {
        index,
        ty: SqlType::INT4,
    };
    assert!(known.allows(&init(0)) && !known.allows(&init(1)) && !known.allows(&init(2)));
    let both = |a: usize, b: usize| init(a).binary(BinaryOp::Add, init(b));
    assert!(known.allows(&both(0, 0)));
    assert!(!known.allows(&both(0, 1)) && !known.allows(&both(1, 0)));
    assert!(known.ready(0) && !known.ready(1));
    assert_eq!(known.get(0).unwrap(), Datum::Int4(7));
    assert_eq!(known.get(1).unwrap_err().state.code(), "XX000");
}

#[test]
fn a_plan_spreads_along_the_scan_that_drives_it() {
    let scan = || {
        Box::new(PhysicalPlan::SeqScan {
            table: suite::table(),
            projection: vec![0],
            filter: None,
        })
    };
    let one = || {
        Box::new(PhysicalPlan::Values {
            schema: vec![],
            rows: vec![],
        })
    };
    let join = |left, right| PhysicalPlan::HashJoin {
        left,
        right,
        kind: JoinKind::Inner,
        keys: vec![],
        residual: None,
    };
    let project = |input| PhysicalPlan::Project {
        input,
        exprs: vec![(Expr::Column(0), "a".into())],
    };
    assert!(spreads(&scan()) && spreads(&project(scan())));
    assert!(spreads(&join(scan(), one())) && !spreads(&join(one(), scan())));
    assert!(!spreads(&one()) && !spreads(&project(one())));
    let func = Func::all().find(|f| f.is_volatile() && f.args().is_empty());
    let args = vec![];
    let drawn = Expr::Func {
        func: func.unwrap(),
        args,
    };
    let exprs = vec![(drawn, "r".into())];
    let input = scan();
    assert!(!spreads(&PhysicalPlan::Project { input, exprs }));
}

/// What the threads of a query without tables share, which `crew` helps.
pub(in crate::ops) fn shared(crew: Arc<dyn Crew>, interrupt: &Arc<Interrupt>) -> Shared {
    let settings = Settings {
        params: [].into(),
        style: Default::default(),
        now: None,
        session: None,
        budget: MemoryBudget::new(1 << 20),
        interrupt: Some(Arc::clone(interrupt)),
        helpers: None,
        watch: None,
        learns: None,
    };
    let root = PhysicalPlan::Values {
        schema: vec![],
        rows: vec![],
    };
    let query = Query { init: vec![], root };
    let source = Arc::new(MemSource::new()) as _;
    Shared::new(Helpers::new(crew, 3), &settings, &source, &query)
}

/// A helper gives up a long search when the query is told to stop.
#[test]
fn what_helpers_search_for_ends_with_the_query() {
    let interrupt = Arc::new(Interrupt::new());
    let shared = shared(Arc::new(Cores(AtomicUsize::new(0))), &interrupt);
    let (known, patterns) = (Known(vec![]), shared.patterns());
    let cx = shared.context(&known, &patterns);
    interrupt.set(Reason::Timeout);
    // Every way to part an odd number of letters is tried.
    let text = |s: &str| Expr::lit(Datum::Text(s.into()));
    let long = Expr::Func {
        func: Func::named("textregexeq", &[TypeKind::Text; 2]).unwrap(),
        args: vec![text(&"a".repeat(201)), text(r"^(a+)(a+)(a+)(a+)\1\2\3\4$")],
    };
    let stopped = eval_row(&long, &[], &cx.env).unwrap_err();
    assert_eq!(stopped, Reason::Timeout.error());
}

/// Takes a step of whatever it was asked for when a core is looked for.
#[derive(Default)]
pub(in crate::ops) struct One(Mutex<Option<Arc<dyn Help>>>);

impl Crew for One {
    fn idle(&self) -> usize {
        if let Some(w) = &*self.0.lock().unwrap() {
            w.help(&mut || false);
        }
        1
    }
    fn call(&self, work: &Arc<dyn Help>, _: usize) {
        *self.0.lock().unwrap() = Some(Arc::clone(work));
    }
    fn dismiss(&self, _: &Arc<dyn Help>) {
        *self.0.lock().unwrap() = None;
    }
}
