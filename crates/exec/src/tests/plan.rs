//! Expression typing and plan schemas against Postgres 17's rules.

use crate::error::SqlState;
use crate::expr::{AggExpr, AggFunc, BinaryOp, Expr};
use crate::plan::{IndexRef, JoinKind, KeyBound, PhysicalPlan, SortKey, TableRef};
use crate::types::{Datum, Field, SqlType, TypeKind};

pub(super) fn t() -> TableRef {
    TableRef {
        id: 7,
        name: "t".into(),
        columns: vec![
            Field::new("id", SqlType::INT8, false),
            Field::new("k", SqlType::INT4, true),
            Field::new("v", SqlType::FLOAT8, true),
            Field::new("s", SqlType::TEXT, true),
            Field::new("b", SqlType::BOOL, true),
            Field::new("n", SqlType::varchar(20), true),
        ],
        primary_key: vec![0],
    }
}

fn scan() -> PhysicalPlan {
    PhysicalPlan::SeqScan {
        table: t(),
        projection: vec![0, 1, 2, 3, 4, 5],
        filter: None,
    }
}

fn types_of(p: &PhysicalPlan) -> Vec<SqlType> {
    p.schema().unwrap().iter().map(|f| f.ty).collect()
}

fn state(p: &PhysicalPlan) -> SqlState {
    p.schema().unwrap_err().state
}

/// The result types `pg_typeof` reports for each aggregate on Postgres 17.
#[test]
fn aggregate_result_types_are_postgres_types() {
    let agg = |func, arg: Option<Expr>| (AggExpr::new(func, arg), String::from("a"));
    let p = PhysicalPlan::HashAggregate {
        input: Box::new(scan()),
        group_by: vec![(Expr::col(1), "k".into())],
        aggs: vec![
            agg(AggFunc::CountStar, None),
            agg(AggFunc::Count, Some(Expr::col(3))),
            agg(AggFunc::Sum, Some(Expr::col(1))),
            agg(AggFunc::Sum, Some(Expr::col(0))),
            agg(AggFunc::Sum, Some(Expr::col(2))),
            agg(AggFunc::Avg, Some(Expr::col(1))),
            agg(AggFunc::Avg, Some(Expr::col(2))),
            agg(AggFunc::Min, Some(Expr::col(3))),
            agg(AggFunc::Max, Some(Expr::col(0))),
            agg(AggFunc::BoolAnd, Some(Expr::col(4))),
            agg(AggFunc::BoolOr, Some(Expr::col(4))),
        ],
    };
    let s = p.schema().unwrap();
    let tys: Vec<SqlType> = s.iter().map(|f| f.ty).collect();
    assert_eq!(
        tys,
        [
            SqlType::INT4,
            SqlType::INT8,
            SqlType::INT8,
            SqlType::INT8,
            SqlType::NUMERIC,
            SqlType::FLOAT8,
            SqlType::NUMERIC,
            SqlType::FLOAT8,
            SqlType::TEXT,
            SqlType::INT8,
            SqlType::BOOL,
            SqlType::BOOL,
        ]
    );
    assert!(!s[1].nullable && !s[2].nullable && s[3].nullable);
}

#[test]
fn aggregates_refuse_what_postgres_has_no_function_for() {
    let bad = |func, arg: Option<Expr>| {
        let p = PhysicalPlan::HashAggregate {
            input: Box::new(scan()),
            group_by: vec![],
            aggs: vec![(AggExpr::new(func, arg), "a".into())],
        };
        state(&p)
    };
    assert_eq!(
        bad(AggFunc::Sum, Some(Expr::col(3))),
        SqlState::UndefinedFunction
    );
    assert_eq!(
        bad(AggFunc::Max, Some(Expr::col(4))),
        SqlState::UndefinedFunction
    );
    assert_eq!(
        bad(AggFunc::BoolAnd, Some(Expr::col(1))),
        SqlState::UndefinedFunction
    );
    assert_eq!(bad(AggFunc::Sum, None), SqlState::DatatypeMismatch);
    assert_eq!(
        bad(AggFunc::CountStar, Some(Expr::col(1))),
        SqlState::DatatypeMismatch
    );
    let mut filtered = AggExpr::new(AggFunc::CountStar, None);
    filtered.filter = Some(Expr::col(1));
    let p = PhysicalPlan::HashAggregate {
        input: Box::new(scan()),
        group_by: vec![],
        aggs: vec![(filtered, "a".into())],
    };
    assert_eq!(state(&p), SqlState::DatatypeMismatch);
}

#[test]
fn scans_project_and_check_their_filter() {
    let p = PhysicalPlan::SeqScan {
        table: t(),
        projection: vec![3, 0],
        filter: Some(Expr::col(4)),
    };
    let s = p.schema().unwrap();
    assert_eq!(
        (s[0].name.as_str(), s[0].ty, s[1].nullable),
        ("s", SqlType::TEXT, false)
    );
    let bad = PhysicalPlan::SeqScan {
        table: t(),
        projection: vec![0],
        filter: Some(Expr::col(1)),
    };
    assert_eq!(state(&bad), SqlState::DatatypeMismatch);
    let past = PhysicalPlan::SeqScan {
        table: t(),
        projection: vec![6],
        filter: None,
    };
    assert_eq!(state(&past), SqlState::UndefinedColumn);
}

#[test]
fn index_scans_and_pk_gets_check_their_keys() {
    let index = IndexRef {
        id: 1,
        name: "t_k".into(),
        columns: vec![1, 3],
        unique: false,
    };
    let bound = |values| {
        Some(KeyBound {
            values,
            inclusive: true,
        })
    };
    let ok = PhysicalPlan::IndexScan {
        table: t(),
        index: index.clone(),
        lo: bound(vec![Expr::lit(Datum::Int4(1))]),
        hi: bound(vec![
            Expr::lit(Datum::Int4(2)),
            Expr::lit(Datum::Text("x".into())),
        ]),
        projection: vec![0],
        filter: None,
    };
    assert_eq!(types_of(&ok), [SqlType::INT8]);
    let wrong = PhysicalPlan::IndexScan {
        table: t(),
        index: index.clone(),
        lo: bound(vec![Expr::lit(Datum::Text("x".into()))]),
        hi: None,
        projection: vec![0],
        filter: None,
    };
    assert_eq!(state(&wrong), SqlState::DatatypeMismatch);
    let long = PhysicalPlan::IndexScan {
        table: t(),
        index,
        lo: None,
        hi: bound(vec![Expr::lit(Datum::Int4(1)); 3]),
        projection: vec![0],
        filter: None,
    };
    assert_eq!(state(&long), SqlState::DatatypeMismatch);
    let get = |key| PhysicalPlan::PkGet {
        table: t(),
        key,
        projection: vec![1],
        filter: None,
    };
    assert_eq!(
        types_of(&get(vec![Expr::Param {
            index: 1,
            ty: SqlType::INT8
        }])),
        [SqlType::INT4]
    );
    assert_eq!(state(&get(vec![])), SqlState::DatatypeMismatch);
    assert_eq!(
        state(&get(vec![Expr::lit(Datum::Int4(1))])),
        SqlState::DatatypeMismatch
    );
}

#[test]
fn joins_concatenate_and_null_the_outer_side() {
    let join = |kind| PhysicalPlan::HashJoin {
        left: Box::new(scan()),
        right: Box::new(scan()),
        kind,
        keys: vec![(Expr::col(0), Expr::col(0)), (Expr::col(3), Expr::col(5))],
        residual: Some(Expr::col(4).binary(BinaryOp::Eq, Expr::col(10))),
    };
    let inner = join(JoinKind::Inner).schema().unwrap();
    assert_eq!(inner.len(), 12);
    assert!(!inner[6].nullable);
    assert!(join(JoinKind::Left).schema().unwrap()[6].nullable);
    assert_eq!(join(JoinKind::Semi).schema().unwrap().len(), 6);
    assert_eq!(join(JoinKind::Anti).schema().unwrap().len(), 6);
    let bad = PhysicalPlan::HashJoin {
        left: Box::new(scan()),
        right: Box::new(scan()),
        kind: JoinKind::Inner,
        keys: vec![(Expr::col(0), Expr::col(1))],
        residual: None,
    };
    assert_eq!(state(&bad), SqlState::DatatypeMismatch);
    let nl = PhysicalPlan::NestedLoopJoin {
        left: Box::new(scan()),
        right: Box::new(scan()),
        kind: JoinKind::Inner,
        predicate: Some(Expr::col(1).binary(BinaryOp::Lt, Expr::col(7))),
    };
    assert_eq!(nl.schema().unwrap().len(), 12);
    let nl_bad = PhysicalPlan::NestedLoopJoin {
        left: Box::new(scan()),
        right: Box::new(scan()),
        kind: JoinKind::Anti,
        predicate: Some(Expr::col(1)),
    };
    assert_eq!(state(&nl_bad), SqlState::DatatypeMismatch);
    assert_eq!(nl.children().len(), 2);
}

#[test]
fn values_filter_project_sort_and_limit_type_check() {
    let values = PhysicalPlan::Values {
        schema: vec![
            Field::new("a", SqlType::INT4, true),
            Field::new("b", SqlType::TEXT, true),
        ],
        rows: vec![
            vec![
                Expr::lit(Datum::Int4(1)),
                Expr::lit(Datum::Text("x".into())),
            ],
            vec![Expr::null(SqlType::INT4), Expr::null(SqlType::TEXT)],
        ],
    };
    assert_eq!(types_of(&values), [SqlType::INT4, SqlType::TEXT]);
    let short = PhysicalPlan::Values {
        schema: vec![Field::new("a", SqlType::INT4, true)],
        rows: vec![vec![]],
    };
    assert_eq!(state(&short), SqlState::DatatypeMismatch);
    let wrong = PhysicalPlan::Values {
        schema: vec![Field::new("a", SqlType::INT4, true)],
        rows: vec![vec![Expr::lit(Datum::Bool(true))]],
    };
    assert_eq!(state(&wrong), SqlState::DatatypeMismatch);
    let filter = PhysicalPlan::Filter {
        input: Box::new(scan()),
        predicate: Expr::col(1),
    };
    assert_eq!(state(&filter), SqlState::DatatypeMismatch);
    let project = PhysicalPlan::Project {
        input: Box::new(scan()),
        exprs: vec![(
            Expr::col(1).binary(BinaryOp::Mul, Expr::col(1)),
            "sq".into(),
        )],
    };
    let s = project.schema().unwrap();
    assert_eq!((s[0].name.as_str(), s[0].ty), ("sq", SqlType::INT4));
    let sort = PhysicalPlan::Sort {
        input: Box::new(scan()),
        keys: vec![SortKey::asc(Expr::col(9))],
    };
    assert_eq!(state(&sort), SqlState::UndefinedColumn);
    let k = SortKey::desc(Expr::col(1));
    assert!(k.descending && k.nulls_first && !SortKey::asc(Expr::col(1)).nulls_first);
    let limit = |l: Expr| PhysicalPlan::Limit {
        input: Box::new(scan()),
        limit: Some(l),
        offset: None,
    };
    assert_eq!(types_of(&limit(Expr::lit(Datum::Int8(3)))).len(), 6);
    assert_eq!(state(&limit(Expr::col(0))), SqlState::UndefinedColumn);
    assert_eq!(
        state(&limit(Expr::lit(Datum::Text("3".into())))),
        SqlState::DatatypeMismatch
    );
}

#[test]
fn writes_check_their_source_and_returning() {
    let values = |tys: &[SqlType]| {
        let schema = tys
            .iter()
            .map(|&ty| Field::new("c", ty, true))
            .collect::<Vec<_>>();
        let row = tys.iter().map(|&ty| Expr::null(ty)).collect();
        Box::new(PhysicalPlan::Values {
            schema,
            rows: vec![row],
        })
    };
    let insert = PhysicalPlan::Insert {
        table: t(),
        columns: vec![0, 3],
        source: values(&[SqlType::INT8, SqlType::varchar(5)]),
        returning: vec![(Expr::col(0), "id".into())],
    };
    assert_eq!(types_of(&insert), [SqlType::INT8]);
    let wrong = PhysicalPlan::Insert {
        table: t(),
        columns: vec![0, 3],
        source: values(&[SqlType::INT8, SqlType::INT4]),
        returning: vec![],
    };
    assert_eq!(state(&wrong), SqlState::DatatypeMismatch);
    let count = PhysicalPlan::Insert {
        table: t(),
        columns: vec![0],
        source: values(&[]),
        returning: vec![],
    };
    assert_eq!(state(&count), SqlState::DatatypeMismatch);
    let update = PhysicalPlan::Update {
        table: t(),
        assignments: vec![(
            1,
            Expr::col(1).binary(BinaryOp::Add, Expr::lit(Datum::Int4(1))),
        )],
        source: Box::new(scan()),
        returning: vec![(Expr::col(1), "k".into())],
    };
    assert_eq!(types_of(&update), [SqlType::INT4]);
    let bad_set = PhysicalPlan::Update {
        table: t(),
        assignments: vec![(1, Expr::col(3))],
        source: Box::new(scan()),
        returning: vec![],
    };
    assert_eq!(state(&bad_set), SqlState::DatatypeMismatch);
    let partial = PhysicalPlan::Delete {
        table: t(),
        source: Box::new(PhysicalPlan::SeqScan {
            table: t(),
            projection: vec![0],
            filter: None,
        }),
        returning: vec![],
    };
    assert_eq!(state(&partial), SqlState::DatatypeMismatch);
    let delete = PhysicalPlan::Delete {
        table: t(),
        source: Box::new(scan()),
        returning: vec![],
    };
    assert!(delete.schema().unwrap().is_empty());
    assert_eq!(delete.children().len(), 1);
}

/// Postgres 17 resolves `max(varchar)` to `max(text)`, and has no `min` or
/// `max` for `boolean`, `bytea`, `uuid`, `json` or `jsonb`.
#[test]
fn min_and_max_resolve_as_postgres_does() {
    let table = TableRef {
        id: 8,
        name: "u".into(),
        columns: [
            SqlType::varchar(20),
            SqlType::bpchar(3),
            SqlType::DATE,
            SqlType::of(TypeKind::Jsonb),
            SqlType::of(TypeKind::Json),
            SqlType::of(TypeKind::Bytea),
            SqlType::of(TypeKind::Uuid),
        ]
        .into_iter()
        .map(|ty| Field::new("c", ty, true))
        .collect(),
        primary_key: vec![],
    };
    let max = |c: usize| {
        let p = PhysicalPlan::HashAggregate {
            input: Box::new(PhysicalPlan::SeqScan {
                table: table.clone(),
                projection: (0..7).collect(),
                filter: None,
            }),
            group_by: vec![],
            aggs: vec![(AggExpr::new(AggFunc::Max, Some(Expr::col(c))), "m".into())],
        };
        p.schema().map(|s| s[0].ty).map_err(|e| e.state)
    };
    assert_eq!(max(0), Ok(SqlType::TEXT));
    assert_eq!(max(1), Ok(SqlType::of(TypeKind::Bpchar)));
    assert_eq!(max(2), Ok(SqlType::DATE));
    for c in 3..7 {
        assert_eq!(max(c), Err(SqlState::UndefinedFunction), "column {c}");
    }
}

/// `select_common_typmod`: a typmod survives `COALESCE` only if every input has it.
#[test]
fn coalesce_keeps_a_typmod_only_when_all_agree() {
    let cols = vec![
        Field::new("a", SqlType::varchar(5), true),
        Field::new("b", SqlType::varchar(10), true),
    ];
    let same = Expr::Coalesce(vec![Expr::col(0), Expr::col(0)]);
    assert_eq!(same.ty(&cols).unwrap(), SqlType::varchar(5));
    let differ = Expr::Coalesce(vec![Expr::col(0), Expr::col(1)]);
    assert_eq!(differ.ty(&cols).unwrap().typmod, -1);
    let with_null = Expr::Coalesce(vec![Expr::col(0), Expr::null(SqlType::TEXT)]);
    assert_eq!(with_null.ty(&cols).unwrap(), SqlType::varchar(5));
}

#[test]
fn init_values_are_typed_and_referenced_in_order() {
    use crate::plan::{InitValue, Query};
    let one_col = PhysicalPlan::SeqScan {
        table: t(),
        projection: vec![1],
        filter: None,
    };
    let filter_on = |index, ty| PhysicalPlan::Filter {
        input: Box::new(scan()),
        predicate: Expr::col(1).binary(BinaryOp::Eq, Expr::InitRef { index, ty }),
    };
    let q = Query {
        init: vec![
            InitValue::Subquery(Box::new(one_col.clone())),
            InitValue::Expr(
                Expr::InitRef {
                    index: 0,
                    ty: SqlType::INT4,
                }
                .binary(
                    BinaryOp::Div,
                    Expr::Param {
                        index: 1,
                        ty: SqlType::INT4,
                    },
                ),
            ),
        ],
        root: filter_on(1, SqlType::INT4),
    };
    assert_eq!(q.schema().unwrap().len(), 6);
    let forward = Query {
        init: vec![InitValue::Expr(Expr::InitRef {
            index: 0,
            ty: SqlType::INT4,
        })],
        root: scan(),
    };
    assert_eq!(
        forward.schema().unwrap_err().state,
        SqlState::DatatypeMismatch
    );
    let wrong_ty = Query {
        init: vec![InitValue::Subquery(Box::new(one_col))],
        root: filter_on(0, SqlType::INT8),
    };
    assert_eq!(
        wrong_ty.schema().unwrap_err().state,
        SqlState::DatatypeMismatch
    );
    let two_cols = Query {
        init: vec![InitValue::Subquery(Box::new(scan()))],
        root: scan(),
    };
    assert_eq!(two_cols.schema().unwrap_err().state, SqlState::SyntaxError);
    let reads_column = Query {
        init: vec![InitValue::Expr(Expr::col(0))],
        root: scan(),
    };
    assert_eq!(
        reads_column.schema().unwrap_err().state,
        SqlState::UndefinedColumn
    );
}
