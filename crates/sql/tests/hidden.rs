//! A table without a primary key has a hidden column, the last one. No statement tells it from
//! the same table without it.

use std::sync::Arc;

use pscale_sql::types::{INT8, SqlType};
use pscale_sql::{
    Catalog, ColumnDef, Constraint, MemCatalog, Settings, SqlError, TableDef, bind_sql,
};

/// The catalog with a hidden column after every table's own.
struct Hidden(MemCatalog);

impl Catalog for Hidden {
    fn version(&self) -> u64 {
        self.0.version()
    }

    fn table(&self, schema: &str, name: &str) -> Option<Arc<TableDef>> {
        let mut t = (*self.0.table(schema, name)?).clone();
        t.columns.push(ColumnDef {
            name: "".into(),
            ty: SqlType::new(INT8),
            not_null: true,
            old_nulls: false,
            default: None,
            identity: None,
            stats: None,
        });
        t.primary_key = Some(vec![t.columns.len() - 1]);
        Some(Arc::new(t))
    }

    fn constraint(&self, table: &TableDef, name: &str) -> Option<Constraint> {
        self.0.constraint(table, name)
    }

    fn schema_exists(&self, schema: &str) -> bool {
        self.0.schema_exists(schema)
    }
}

fn shape(c: &dyn Catalog, sql: &str) -> Result<Vec<(String, SqlType)>, SqlError> {
    let bound = bind_sql(c, &Settings::default(), sql, &[])?;
    let columns = bound.columns();
    Ok(columns.iter().map(|c| (c.name.clone(), c.ty)).collect())
}

#[test]
fn no_statement_shows_the_row_id() {
    let mut plain = MemCatalog::new();
    plain
        .apply_ddl("create table t (a int, b text); create table u (b text, c int)")
        .unwrap();
    let hidden = Hidden(plain.clone());
    for (sql, columns) in [
        ("select * from t", Some(2)),
        ("select t.* from t, u", Some(2)),
        ("select * from t natural join u", Some(3)),
        ("select * from t join u using (b)", Some(3)),
        ("select * from t full join u on a = c", Some(4)),
        ("select * from t x(p, q)", Some(2)),
        ("select * from t x(p, q, r)", None),
        ("select * from (select * from t) s", Some(2)),
        ("select * from (select * from t) s(p, q, r)", None),
        ("select \"\" from t", None),
        ("insert into t values (1, 'x') returning *", Some(2)),
        ("insert into t values (1, 'x', 2)", None),
        ("insert into t select * from t", Some(0)),
        ("insert into t select a, b, 1 from t", None),
        ("update t set a = 1 returning *", Some(2)),
        ("delete from t returning t.*", Some(2)),
        ("select a from t where a in (select * from t)", None),
        ("select count(*) from t", Some(1)),
    ] {
        let ours = shape(&hidden, sql);
        assert_eq!(ours, shape(&plain, sql), "{sql}");
        assert_eq!(ours.ok().map(|c| c.len()), columns, "{sql}");
    }
}
