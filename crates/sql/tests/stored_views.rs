//! `CREATE VIEW` as it is read, and a view whose tables have changed since.

use std::sync::Arc;

use pscale_exec::scalar::eval::Env;
use pscale_sql::utility::{CreateView, NewView, Utility, utility};
use pscale_sql::{
    Catalog, CheckOption, MemCatalog, Needed, Settings, SqlError, TableDef, ViewDef, ViewOptions,
    bind_sql,
};

#[derive(Default)]
struct Views {
    tables: MemCatalog,
    views: Vec<Arc<ViewDef>>,
}

impl Catalog for Views {
    fn version(&self) -> u64 {
        1
    }

    fn table(&self, schema: &str, name: &str) -> Option<Arc<TableDef>> {
        self.tables.table(schema, name)
    }

    fn view(&self, schema: &str, name: &str) -> Option<Arc<ViewDef>> {
        let mut all = self.views.iter();
        all.find(|v| v.schema == schema && v.name == name).cloned()
    }

    fn table_by_id(&self, id: u32) -> Option<Arc<TableDef>> {
        let all = ["t", "u", "renamed"].into_iter();
        { all.filter_map(|n| self.tables.table("public", n)) }.find(|t| t.id == id)
    }

    fn view_by_id(&self, id: u32) -> Option<Arc<ViewDef>> {
        self.views.iter().find(|v| v.id == id).cloned()
    }

    fn constraint(&self, table: &TableDef, name: &str) -> Option<pscale_sql::Constraint> {
        self.tables.constraint(table, name)
    }

    fn schema_exists(&self, schema: &str) -> bool {
        schema == "public"
    }
}

fn of(sql: &str) -> CreateView {
    let raw = pscale_sql::parse::parse(sql, true).unwrap();
    match utility(&raw[0], sql).unwrap() {
        Some(Utility::CreateView(v)) => *v,
        other => panic!("{other:?}"),
    }
}

impl Views {
    fn new() -> Views {
        let mut tables = MemCatalog::new();
        let ddl =
            "create table t (a int primary key, b text, c int); create table u (a int, d int)";
        tables.apply_ddl(ddl).unwrap();
        let mut out = Views::default();
        // As those of a user.
        for name in ["t", "u"] {
            let mut t = (*tables.table("public", name).unwrap()).clone();
            t.id += 20_000;
            out.tables.put(t);
        }
        out
    }

    fn read(&self, sql: &str) -> Result<NewView, SqlError> {
        of(sql).read(self, &Settings::default(), &Env::default())
    }

    fn create(&mut self, sql: &str) {
        let new = self.read(sql).expect(sql);
        self.views.push(Arc::new(ViewDef {
            id: 30_000 + self.views.len() as u32,
            schema: "public".into(),
            name: of(sql).name.name,
            query: new.text,
            search_path: Vec::new(),
            columns: new.query.columns,
            stood_for: new.query.stood_for,
            options: new.options,
        }));
    }

    fn columns(&self, sql: &str) -> Result<Vec<String>, SqlError> {
        let bound = bind_sql(self, &Settings::default(), sql, &[])?;
        Ok(bound.columns().iter().map(|c| c.name.clone()).collect())
    }

    fn change(&mut self, table: &str, f: impl FnOnce(&mut TableDef)) {
        let mut t = (*self.tables.table("public", table).unwrap()).clone();
        f(&mut t);
        self.tables.put(t);
    }
}

fn code(e: SqlError) -> (String, String, Option<u32>) {
    (e.code.to_string(), e.message, e.position)
}

#[test]
fn the_text_of_a_view_is_its_query() {
    let c = Views::new();
    for (sql, text) in [
        ("create view v as select a from t", "select a from t"),
        (
            "create or replace view public.v (\"as\", y) with (security_barrier) as (select a as as, b from t) ; ",
            "(select a as as, b from t)",
        ),
        (
            "create view v as -- first\n select 1 /* one */ as x -- last\n",
            "-- first\n select 1 /* one */ as x",
        ),
        (
            "create view v as with q as (select 1) select * from q",
            "with q as (select 1) select * from q",
        ),
        (
            "create recursive view \"V\" (n, \"M\") as values (1, 2) union select n + 1, 2 from \"V\" where n < 3",
            "WITH RECURSIVE \"V\" (n, \"M\") AS (values (1, 2) union select n + 1, 2 from \"V\" where n < 3) \
             SELECT n, \"M\" FROM \"V\"",
        ),
    ] {
        assert_eq!(c.read(sql).expect(sql).text, text);
    }
}

/// The limit is of what the views add: a statement may have a longer list than that.
#[test]
fn a_long_list_is_written_through_a_view() {
    let mut c = Views::new();
    c.create("create view v as select a, c + 1 as x, a::text as y from t");
    c.create("create view w as select a, x + 1 as x, y || 'z' as y from v");
    let of = |f: fn(i32) -> String| (0..9_000).map(f).collect::<Vec<_>>().join(", ");
    for (column, list) in [
        ("x", of(|i| i.to_string())),
        ("y", of(|i| format!("'{i}'"))),
    ] {
        for sql in ["delete from w", "update w set a = 1"] {
            let sql = format!("{sql} where {column} in ({list}) returning x, y");
            assert_eq!(c.columns(&sql).map_err(code).unwrap(), ["x", "y"]);
        }
    }
}

#[test]
fn what_a_view_needs_is_noted() {
    let c = Views::new();
    use Needed::{Column, Key, Whole};
    let (t, u) = (
        c.tables.table("public", "t").unwrap().id,
        c.tables.table("public", "u").unwrap().id,
    );
    for (query, needs) in [
        ("select 1 from t", vec![(t, Whole)]),
        ("select b from t", vec![(t, Whole), (t, Column(1))]),
        (
            "select x.* from u x",
            vec![(u, Whole), (u, Column(0)), (u, Column(1))],
        ),
        (
            "select 1 from t join u using (a) where exists (select 1 from t i where i.c = d)",
            vec![
                (t, Whole),
                (t, Column(0)),
                (t, Column(2)),
                (u, Whole),
                (u, Column(0)),
                (u, Column(1)),
            ],
        ),
        (
            "select a, b from t group by a",
            vec![(t, Whole), (t, Column(0)), (t, Column(1)), (t, Key)],
        ),
        (
            "select a from t group by a order by count(c)",
            vec![(t, Whole), (t, Column(0)), (t, Column(2))],
        ),
        ("with t as (select 1) select * from t", vec![]),
        ("select 1", vec![]),
    ] {
        let new = c.read(&format!("create view v as {query}")).expect(query);
        let all: Vec<_> = new.query.needs.into_iter().collect();
        assert_eq!(all, needs, "{query}");
    }
}

#[test]
fn a_view_means_what_it_did_when_its_tables_have_other_names() {
    let mut c = Views::new();
    c.create("create view v (x, y) as select a, b from public.t where c > 0");
    c.create("create view s as select * from t natural join u");
    c.create("create view w as select * from v");
    let all = ["select * from v", "select * from s", "select * from w"];
    let before = all.map(|sql| c.columns(sql).unwrap());
    assert_eq!(before[0], ["x", "y"]);
    assert_eq!(before[1], ["a", "b", "c", "d"]);
    // `t` and its columns get other names, and another table and columns theirs.
    c.change("t", |t| {
        t.name = "renamed".into();
        for (column, name) in t.columns.iter_mut().zip(["b", "a", "d"]) {
            column.name = name.into();
        }
        let mut new = t.columns[1].clone();
        new.name = "c".into();
        t.columns.push(new);
    });
    let mut other = (*c.tables.table("public", "u").unwrap()).clone();
    (other.id, other.name) = (25_000, "t".into());
    c.tables.put(other);
    let mut view = (*c.views[0]).clone();
    view.columns[0].name = "z".into();
    c.views[0] = Arc::new(view);
    assert_eq!(c.columns(all[0]).unwrap(), ["z", "y"]);
    assert_eq!(c.columns(all[1]).unwrap(), before[1]);
    assert_eq!(c.columns(all[2]).unwrap(), before[2]);
}

#[test]
fn views_within_themselves_or_too_many_are_refused() {
    let mut c = Views::new();
    c.create("create view v as select 1 as a");
    c.create("create view w as select a from v");
    let mut v = (*c.views[0]).clone();
    v.query = "select a from w".into();
    v.stood_for = c
        .read("create view x as select a from w")
        .unwrap()
        .query
        .stood_for;
    c.views[0] = Arc::new(v);
    let e = "infinite recursion detected in rules for relation \"v\"";
    let got = c.columns("select * from v").unwrap_err();
    assert_eq!(code(got), ("42P17".into(), e.into(), None));

    // As deep as goes, on the stack of a session.
    let deep = || {
        let mut c = Views::new();
        c.create("create view v0 as select 1 as a");
        let refused = (1..300).find_map(|i| {
            let sql = format!("create view v{i} as select a from v{}", i - 1);
            let e = c.read(&sql).err();
            if e.is_none() {
                c.create(&sql);
            }
            e.map(|e| (i, e.code.to_string()))
        });
        assert_eq!(refused, Some((257, "54001".to_string())));
        assert_eq!(c.columns("select * from v255").unwrap(), ["a"]);
    };
    let builder = std::thread::Builder::new().stack_size(pscale_sql::STACK_BYTES);
    builder.spawn(deep).unwrap().join().unwrap();

    let mut c = Views::new();
    c.create("create view v0 as select 1 as a");
    let e = (1..).find_map(|i| {
        let before = i - 1;
        let sql = format!("create view v{i} as select x.a from v{before} x, v{before}");
        let e = c.read(&sql).err();
        if e.is_none() {
            c.create(&sql);
        }
        e
    });
    let (code, message, _) = code(e.unwrap());
    let all = (&*code, &*message);
    assert_eq!(all, ("54000", "a statement reads too many views"));
}

#[test]
fn what_is_no_view_is_refused() {
    let c = Views::new();
    let options = |sql| c.read(sql).expect(sql).options;
    let sql = "create view v with (security_barrier = no, security_invoker) as select 1";
    let both = ViewOptions {
        barrier: Some(false),
        invoker: Some(true),
        check: None,
    };
    assert_eq!(options(sql), both);
    for (sql, check) in [
        (
            "create view v as select a from t with check option",
            CheckOption::Cascaded,
        ),
        (
            "create view v as select a from t with cascaded check option",
            CheckOption::Cascaded,
        ),
        (
            "create view v as select a from t with local check option",
            CheckOption::Local,
        ),
        (
            "create view v with (check_option = 'LOCAL') as select a from t",
            CheckOption::Local,
        ),
    ] {
        assert_eq!(options(sql).check, Some(check), "{sql}");
    }
    for (sql, state, message, position) in [
        (
            "create view v as select nope from t",
            "42703",
            "column \"nope\" does not exist",
            Some(25),
        ),
        (
            "create temp view v as select nope from t",
            "42703",
            "column \"nope\" does not exist",
            Some(30),
        ),
        (
            "create temp view v as select 1",
            "0A000",
            "a temporary view is not supported",
            None,
        ),
        (
            "create view v as select 1 with check option",
            "0A000",
            "WITH CHECK OPTION is supported only on automatically updatable views",
            None,
        ),
        (
            "create view v with (check_option = local) as select nope from t",
            "42703",
            "column \"nope\" does not exist",
            Some(53),
        ),
        (
            "create view v as select $1",
            "42P02",
            "there is no parameter $1",
            Some(25),
        ),
        (
            "create view v as select 'nope'::regclass",
            "42P01",
            "relation \"nope\" does not exist",
            Some(25),
        ),
        (
            "create view v as select 1 into x",
            "0A000",
            "views must not contain SELECT INTO",
            None,
        ),
    ] {
        let got = code(c.read(sql).unwrap_err());
        assert_eq!(got, (state.into(), message.into(), position), "{sql}");
    }
    // Backslashes would mean something else when it is read again.
    let old = Settings {
        standard_conforming_strings: false,
        ..Settings::default()
    };
    let read = |sql| of(sql).read(&c, &old, &Env::default());
    assert!(read("create view v as select 'a'").is_ok());
    let e = read(r"create view v as select 'a\\b'").unwrap_err();
    assert_eq!(e.code.as_str(), "0A000");
}

/// A query as deep as goes, however it nests, is written back on the stack of a session.
#[test]
fn the_deepest_queries_are_written_back() {
    let one = |[before, open, inner, close, after]: [&str; 5]| {
        let mut c = Views::new();
        let mut deepest = 0;
        for n in (0..9).map(|k| 100 << k) {
            let (open, close) = (open.repeat(n), close.repeat(n));
            let sql = format!("create view v{n} as {before}{open}{inner}{close}{after}");
            // The parser and the binder have limits of their own.
            if pscale_sql::parse::parse(&sql, true).is_err() || c.read(&sql).is_err() {
                break;
            }
            c.create(&sql);
            deepest = n;
            for pretty in [false, true] {
                let layout = pscale_sql::Layout {
                    pretty,
                    width: Some(0),
                };
                let path = ["public".to_string()];
                let view = c.views.last().unwrap();
                let shown = pscale_sql::shown_view(&c, view, &path, <&_>::default(), layout);
                assert!(shown.unwrap().len() > n);
            }
        }
        assert!(deepest >= 400, "{before}{open}: {deepest}");
    };
    let exists = "exists (select 1 from t where ";
    let shapes = [
        ["select ", "a + ", "a", "", " as x from t"],
        ["select ", "abs(", "a", ")", " as x from t"],
        ["select a from t where ", "not (", "a > 1", ")", ""],
        ["", "select x.a from (", "select a from t", ") x", ""],
        ["select a from t where ", exists, "a > 1", ")", ""],
        ["", "(select a from t union ", "select a from t", ")", ""],
        [
            "select ",
            "case when a > 1 then 1 else ",
            "2",
            " end",
            " as x from t",
        ],
    ];
    let stack = match cfg!(debug_assertions) {
        true => 1 << 30,
        false => pscale_sql::STACK_BYTES,
    };
    let all = shapes.map(|shape| {
        let builder = std::thread::Builder::new().stack_size(stack);
        builder.spawn(move || one(shape)).unwrap()
    });
    all.into_iter().for_each(|t| t.join().unwrap());
}
