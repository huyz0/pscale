//! What has a code, and what a code may hold.

use super::*;
use crate::error::ExecError;
use crate::expr::{AggExpr, AggFunc, BinaryOp, Expr, JsonAgg};
use crate::func::Func;
use crate::plan::{IndexRef, JoinKind, KeyBound, KeyPart, SortKey, TableRef};
use crate::row::{Lacked, Short};
use crate::scalar::json::jsonb_in;
use crate::types::array::{Dim, build};
use crate::types::{Datum, Field, Interval, Numeric, SqlType, TimeTz, TypeKind};

struct Known;

impl Constants for Known {
    fn param(&self, index: u32) -> Option<Datum> {
        (index == 1).then_some(Datum::Int4(11))
    }

    fn init(&self, index: usize) -> Option<Datum> {
        (index == 0).then_some(Datum::Int4(22))
    }
}

/// Without names, which are not sent.
fn table() -> TableRef {
    let field = |ty| Field::new("", ty, true);
    let lacked = vec![Lacked::Null, Lacked::None, Lacked::Value([1, 2].into())];
    TableRef {
        id: 1 << 40,
        name: String::new(),
        alias: None,
        columns: vec![
            field(SqlType::INT4),
            field(SqlType::varchar(20)),
            field(SqlType::of(TypeKind::TimestampTz)),
            field(SqlType::DATE),
        ],
        primary_key: vec![0],
        short: Some(Short::new(1, lacked).unwrap().into()),
        heap: 3,
        scan: 0,
    }
}

fn index() -> IndexRef {
    IndexRef {
        id: 300,
        name: String::new(),
        columns: vec![1, 0],
        unique: true,
    }
}

fn scan(filter: Option<Expr>) -> PhysicalPlan {
    PhysicalPlan::SeqScan {
        table: table(),
        projection: vec![0, 1, 2, 3],
        filter,
    }
}

fn int(value: i32) -> Expr {
    Expr::Literal {
        value: Datum::Int4(value),
        ty: SqlType::INT4,
    }
}

fn eq(left: Expr, right: Expr) -> Expr {
    Expr::Binary {
        op: BinaryOp::Eq,
        left: Box::new(left),
        right: Box::new(right),
    }
}

fn there(plan: &PhysicalPlan) -> Option<PhysicalPlan> {
    let mut out = Vec::new();
    encode(plan, &Known, &mut out).then(|| {
        let mut left = &out[..];
        let got = decode(&mut left).unwrap();
        assert!(left.is_empty());
        got
    })
}

fn same(plan: &PhysicalPlan) {
    assert_eq!(there(plan).as_ref(), Some(plan));
}

#[test]
fn every_way_to_a_tables_rows_comes_back() {
    let (projection, filter) = (vec![2, 0], Some(eq(Expr::col(0), int(-5))));
    let bound = |v, inclusive| {
        Some(KeyBound {
            values: vec![v],
            inclusive,
        })
    };
    same(&scan(filter.clone()));
    let range = PhysicalPlan::IndexScan {
        table: table(),
        index: index(),
        lo: bound(int(1), false),
        hi: bound(int(i32::MIN), true),
        not_null: true,
        backward: false,
        ordered: true,
        projection: projection.clone(),
        filter: None,
    };
    same(&range);
    same(&PhysicalPlan::IndexProbe {
        table: table(),
        index: index(),
        key: vec![
            KeyPart::One(int(1)),
            KeyPart::List(vec![int(2), int(3)]),
            KeyPart::Array(int(4)),
        ],
        backward: true,
        ordered: false,
        projection: projection.clone(),
        filter: filter.clone(),
    });
    same(&PhysicalPlan::PkGet {
        table: table(),
        key: vec![int(9)],
        projection,
        filter,
    });
    let keyed = PhysicalPlan::Keyed {
        input: Box::new(scan(None)),
        pins: 0,
        index: index(),
        one: true,
        only: false,
    };
    same(&PhysicalPlan::First {
        input: Box::new(PhysicalPlan::Append {
            schema: table().columns,
            inputs: vec![keyed, scan(None)],
        }),
        on: vec![0],
    });
}

#[test]
fn every_kind_of_join_comes_back() {
    use JoinKind::{Anti, Full, Inner, Left, NotIn, Semi};
    for kind in [Inner, Left, Full, Semi, Anti, NotIn] {
        let side = || Box::new(scan(None));
        same(&PhysicalPlan::HashJoin {
            left: side(),
            right: side(),
            kind,
            keys: vec![(Expr::col(0), Expr::col(0))],
            residual: Some(eq(Expr::col(0), Expr::col(4))),
        });
        same(&PhysicalPlan::NestedLoopJoin {
            left: side(),
            right: side(),
            kind,
            predicate: None,
        });
    }
}

fn array(of: &[&str]) -> Box<[u8]> {
    let dims = [Dim {
        len: of.len() as i32,
        lower: 1,
    }];
    let each = |i: usize| Ok::<_, ExecError>(Datum::Text(of[i].into()));
    build(TypeKind::Text, &dims, each).unwrap()
}

#[test]
fn every_kind_of_value_comes_back() {
    let bytes = || Box::from([0u8, 255, 3].as_slice());
    let inet = [2, 10, 0, 0, 1, 32].as_slice();
    let array = array(&["a", "ü"]);
    let values = [
        Datum::Null,
        Datum::Bool(true),
        Datum::Int2(-1),
        Datum::Int4(i32::MIN),
        Datum::Int8(i64::MIN),
        Datum::Float4(-0.5),
        Datum::Float8(f64::INFINITY),
        Datum::Numeric(Numeric::NAN),
        Datum::Numeric(Numeric {
            mantissa: -(1 << 100),
            scale: 7,
        }),
        Datum::Text("ü".into()),
        Datum::Bpchar("a ".into()),
        Datum::Bytea(bytes()),
        Datum::Date(-3),
        Datum::Time(5),
        Datum::TimeTz(TimeTz {
            micros: 9,
            zone: -3600,
        }),
        Datum::Timestamp(-8),
        Datum::TimestampTz(8),
        Datum::Interval(Interval {
            months: 1,
            days: -2,
            micros: 3,
        }),
        Datum::Uuid([7; 16]),
        Datum::Oid(u32::MAX),
        Datum::Json("{}".into()),
        jsonb_in("{\"a\": [1, null]}", None).unwrap(),
        Datum::JsonPath("$".into()),
        Datum::Word(TypeKind::Macaddr, 77),
        Datum::Packed(TypeKind::Inet, inet.into()),
        Datum::Array(array.clone()),
    ];
    for value in values {
        let mut out = Vec::new();
        let mut to = Writer {
            out: &mut out,
            with: &Unknown,
            deep: 0,
        };
        Code::put(&value, &mut to).unwrap();
        let mut from = Reader {
            left: &out,
            deep: 0,
        };
        assert_eq!(<Datum as Code>::take(&mut from), Some(value));
        assert!(from.left.is_empty());
    }
}

/// Bytes that are no value of their type are refused: what computes with one takes it for whole.
#[test]
fn a_value_that_is_not_whole_is_refused() {
    let cut = |b: &[u8]| Box::from(&b[..b.len() - 1]);
    let Datum::Jsonb(json) = jsonb_in("[1, 2]", None).unwrap() else {
        panic!("it is jsonb");
    };
    for value in [
        Datum::Array(cut(&array(&["a", "b"]))),
        Datum::Jsonb(cut(&json)),
        Datum::Packed(TypeKind::Inet, [9, 9].into()),
        Datum::Packed(TypeKind::Varbit, [1, 9].into()),
    ] {
        let mut out = Vec::new();
        let mut to = Writer {
            out: &mut out,
            with: &Unknown,
            deep: 0,
        };
        Code::put(&value, &mut to).unwrap();
        let (left, deep) = (&out[..], 0);
        assert_eq!(
            <Datum as Code>::take(&mut Reader { left, deep }),
            None,
            "{out:?}"
        );
    }
}

#[test]
fn numbers_take_the_bytes_they_need() {
    for (n, long) in [(0, 1), (127, 1), (128, 2), (1 << 40, 6), (u64::MAX, 10)] {
        let mut out = Vec::new();
        let mut to = Writer {
            out: &mut out,
            with: &Unknown,
            deep: 0,
        };
        n.put(&mut to).unwrap();
        assert_eq!(out.len(), long);
        let mut from = Reader {
            left: &out,
            deep: 0,
        };
        assert_eq!(u64::take(&mut from), Some(n));
    }
    // More than 64 bits.
    let mut long = [0xff; 10];
    long[9] = 2;
    let mut from = Reader {
        left: &long,
        deep: 0,
    };
    assert_eq!(u64::take(&mut from), None);
}

/// A code cannot ask for memory that its length does not pay for.
#[test]
fn a_length_beyond_the_code_is_refused() {
    let mut code = Vec::new();
    assert!(encode(&scan(None), &Known, &mut code));
    let huge = [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 1];
    for at in 0..code.len() {
        let mut bad = code[..at].to_vec();
        bad.extend(huge);
        assert_eq!(decode(&mut &bad[..]), None, "at {at}");
    }
}

#[test]
fn what_does_not_change_is_sent_as_a_constant() {
    let (one, two) = (
        Expr::Param {
            index: 1,
            ty: SqlType::INT4,
        },
        Expr::InitRef {
            index: 0,
            ty: SqlType::INT4,
        },
    );
    let got = there(&scan(Some(eq(one, two))));
    assert_eq!(got, Some(scan(Some(eq(int(11), int(22))))));
    let (no, none) = (
        Expr::Param {
            index: 2,
            ty: SqlType::INT4,
        },
        Expr::InitRef {
            index: 1,
            ty: SqlType::INT4,
        },
    );
    assert_eq!(there(&scan(Some(eq(int(1), no)))), None);
    assert_eq!(there(&scan(Some(eq(int(1), none)))), None);
}

fn cast(arg: Expr, to: SqlType) -> Expr {
    Expr::Cast {
        arg: Box::new(arg),
        to,
    }
}

/// The settings of the session are not sent, so nothing that reads them is.
#[test]
fn what_reads_the_session_stays() {
    let project = |e| PhysicalPlan::Project {
        input: Box::new(scan(None)),
        exprs: vec![(e, String::new())],
    };
    let call = |oid, args| Expr::Func {
        func: Func::by_oid(oid).unwrap(),
        args,
    };
    same(&project(cast(Expr::col(0), SqlType::TEXT)));
    // In a time zone, and by DateStyle.
    assert_eq!(there(&project(cast(Expr::col(2), SqlType::DATE))), None);
    assert_eq!(there(&project(cast(Expr::col(3), SqlType::TEXT))), None);
    // random() and now().
    assert_eq!(there(&project(call(1598, vec![]))), None);
    assert_eq!(there(&project(call(1299, vec![]))), None);
    // As the condition of a join, whose right side has the column.
    let join = |on, residual| PhysicalPlan::HashJoin {
        left: Box::new(scan(None)),
        right: Box::new(scan(None)),
        kind: JoinKind::Inner,
        keys: vec![(cast(Expr::col(0), SqlType::TEXT), on)],
        residual,
    };
    same(&join(cast(Expr::col(0), SqlType::TEXT), None));
    assert_eq!(there(&join(cast(Expr::col(3), SqlType::TEXT), None)), None);
    let of = eq(cast(Expr::col(7), SqlType::TEXT), Expr::col(1));
    assert_eq!(there(&join(Expr::col(1), Some(of))), None);
}

/// `jsonb_path_exists(target, path)`: whether it reads the time zone is in the path.
#[test]
fn a_path_that_is_not_known_stays() {
    let doc = Expr::Literal {
        value: Datum::Null,
        ty: SqlType::of(TypeKind::Jsonb),
    };
    let of = |path| {
        scan(Some(Expr::Func {
            func: Func::by_oid(4010).unwrap(),
            args: vec![doc.clone(), path],
        }))
    };
    let ty = SqlType::of(TypeKind::JsonPath);
    let path = |p: &str| Expr::Literal {
        value: Datum::JsonPath(p.into()),
        ty,
    };
    same(&of(path("$.\"a\"")));
    assert_eq!(there(&of(path("$.time_tz()"))), None);
    assert_eq!(there(&of(Expr::Param { index: 1, ty })), None);
}

#[test]
fn what_has_no_number_stays() {
    let sort = SortKey::desc(Expr::col(0));
    let agg = |func| PhysicalPlan::HashAggregate {
        input: Box::new(scan(None)),
        group_by: vec![(Expr::col(1), String::new())],
        aggs: vec![(AggExpr::new(func, Some(Expr::col(0))), String::new())],
    };
    same(&PhysicalPlan::Limit {
        input: Box::new(PhysicalPlan::Sort {
            input: Box::new(agg(AggFunc::Sum)),
            keys: vec![sort],
        }),
        limit: Some(cast(int(1), SqlType::INT8)),
        offset: None,
    });
    let json = AggFunc::Json(JsonAgg {
        binary: false,
        object: false,
        strict: false,
        unique: false,
    });
    assert_eq!(there(&agg(json)), None);
    let common = PhysicalPlan::Common {
        index: 0,
        schema: vec![],
        called: None,
    };
    assert_eq!(there(&common), None);
}

/// What is read runs down the stack, however the code came to be.
#[test]
fn plans_are_as_deep_as_may_be() {
    let deep = |n| {
        let mut plan = scan(None);
        for _ in 0..n {
            plan = PhysicalPlan::Limit {
                input: Box::new(plan),
                limit: None,
                offset: None,
            };
        }
        plan
    };
    // Below the scan are its table and what a row of that lacks.
    same(&deep(DEEPEST - 2));
    assert_eq!(there(&deep(DEEPEST - 1)), None);
    // Limits without end: the number of the node, then that of its input.
    let endless = [12; 100_000];
    assert_eq!(decode(&mut &endless[..]), None);
}
