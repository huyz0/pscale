//! A small DDL reader that builds a [`MemCatalog`] from `CREATE TABLE` and `CREATE INDEX`,
//! for tests, benchmarks and the oracle's schemas until `pscale-catalog` stores DDL.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{ConstrType, CreateStmt, IndexStmt};

use crate::bind::{inner, string};
use crate::catalog::{Catalog, ColumnDef, IndexDef, MemCatalog, TableDef};
use crate::division::Place;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::parse::parse;
use crate::types;

impl MemCatalog {
    /// Applies each `CREATE TABLE` and `CREATE INDEX` in `sql`; other statements are skipped.
    pub fn apply_ddl(&mut self, sql: &str) -> SqlResult<()> {
        for raw in parse(sql, true)? {
            match raw.stmt.as_deref().and_then(inner) {
                Some(N::CreateStmt(c)) => self.create_table(c, sql)?,
                Some(N::IndexStmt(i)) => self.create_index(i)?,
                _ => {}
            }
        }
        Ok(())
    }

    fn create_table(&mut self, c: &CreateStmt, sql: &str) -> SqlResult<()> {
        let rel = c
            .relation
            .as_ref()
            .ok_or_else(|| SqlError::new(SqlState::SYNTAX_ERROR, "no table name"))?;
        let mut columns = Vec::new();
        let mut pk: Option<Vec<usize>> = None;
        for e in &c.table_elts {
            match inner(e) {
                Some(N::ColumnDef(d)) => {
                    let tn = d.type_name.as_ref();
                    let names: Vec<&str> = tn
                        .map(|t| t.names.iter().filter_map(string).collect())
                        .unwrap_or_default();
                    let mods: Vec<i32> = tn
                        .map(|t| {
                            t.typmods
                                .iter()
                                .filter_map(|m| match inner(m) {
                                    Some(N::AConst(a)) => match &a.val {
                                        Some(pg_query::protobuf::a_const::Val::Ival(i)) => {
                                            Some(i.ival)
                                        }
                                        _ => None,
                                    },
                                    _ => None,
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let name = names.last().copied().unwrap_or("");
                    let schema = (names.len() > 1).then(|| names[names.len() - 2]);
                    let (name, mods) = match name {
                        "serial" => ("int4", mods),
                        "bigserial" => ("int8", mods),
                        n => (n, mods),
                    };
                    let ty = types::resolve_type_name(schema, name, &mods, false);
                    let ty = types::bounded(ty, tn.is_some_and(|t| !t.array_bounds.is_empty()))?;
                    let mut col = ColumnDef {
                        name: d.colname.as_str().into(),
                        ty,
                        not_null: d.is_not_null,
                        old_nulls: false,
                        default: None,
                        identity: None,
                        stats: None,
                    };
                    for k in &d.constraints {
                        if let Some(N::Constraint(k)) = inner(k) {
                            match ConstrType::try_from(k.contype) {
                                Ok(ConstrType::ConstrNotnull) => col.not_null = true,
                                Ok(ConstrType::ConstrPrimary) => {
                                    col.not_null = true;
                                    pk = Some(vec![columns.len()]);
                                }
                                Ok(ConstrType::ConstrDefault) if k.raw_expr.is_some() => {
                                    col.default = Some(default_text(sql, k.location));
                                }
                                _ => {}
                            }
                        }
                    }
                    columns.push(col);
                }
                Some(N::Constraint(k)) if k.contype == ConstrType::ConstrPrimary as i32 => {
                    let mut key = Vec::new();
                    for n in k.keys.iter().filter_map(string) {
                        let i = columns
                            .iter()
                            .position(|c: &ColumnDef| *c.name == *n)
                            .ok_or_else(|| {
                                SqlError::new(
                                    SqlState::UNDEFINED_COLUMN,
                                    format!("column \"{n}\" named in key does not exist"),
                                )
                            })?;
                        columns[i].not_null = true;
                        key.push(i);
                    }
                    pk = Some(key);
                }
                _ => {}
            }
        }
        let schema = if rel.schemaname.is_empty() {
            "public".to_string()
        } else {
            rel.schemaname.clone()
        };
        let id = self.next_id();
        self.put(TableDef {
            id,
            schema,
            name: rel.relname.clone(),
            columns,
            primary_key: pk,
            indexes: Vec::new(),
            searches: Vec::new(),
            checks: Vec::new(),
            rows: None,
            short: None,
            heap: 0,
            made: None,
            divided: None,
            place: Place::Home,
        });
        Ok(())
    }

    fn create_index(&mut self, i: &IndexStmt) -> SqlResult<()> {
        let rel = i
            .relation
            .as_ref()
            .ok_or_else(|| SqlError::new(SqlState::SYNTAX_ERROR, "no table name"))?;
        let schema = if rel.schemaname.is_empty() {
            "public"
        } else {
            &rel.schemaname
        };
        let mut t = self
            .table(schema, &rel.relname)
            .map(|t| (*t).clone())
            .ok_or_else(|| {
                SqlError::new(
                    SqlState::UNDEFINED_TABLE,
                    format!("relation \"{}\" does not exist", rel.relname),
                )
            })?;
        let mut cols = Vec::new();
        for p in &i.index_params {
            if let Some(N::IndexElem(e)) = inner(p) {
                let c = t
                    .columns
                    .iter()
                    .position(|c| *c.name == *e.name)
                    .ok_or_else(|| {
                        SqlError::new(
                            SqlState::UNDEFINED_COLUMN,
                            format!("column \"{}\" does not exist", e.name),
                        )
                    })?;
                cols.push(c);
            }
        }
        let id = self.next_id();
        t.indexes.push(IndexDef {
            id,
            name: if i.idxname.is_empty() {
                format!("{}_idx{}", t.name, t.indexes.len())
            } else {
                i.idxname.clone()
            },
            columns: cols,
            classes: Vec::new(),
            unique: i.unique,
            moved: 0,
        });
        self.put(t);
        Ok(())
    }
}

/// A `DEFAULT` expression's text: from after the `DEFAULT` keyword at or after the
/// constraint's location to the end of the column definition.
fn default_text(sql: &str, loc: i32) -> String {
    let start = usize::try_from(loc).unwrap_or(0).min(sql.len());
    let after = sql[start..]
        .to_ascii_uppercase()
        .find("DEFAULT")
        .map_or(start, |i| start + i + "DEFAULT".len());
    let rest = &sql[after..];
    let mut depth = 0i32;
    let mut end = rest.len();
    let mut quote = false;
    for (i, ch) in rest.char_indices() {
        match ch {
            '\'' => quote = !quote,
            '(' if !quote => depth += 1,
            ')' if !quote && depth == 0 => {
                end = i;
                break;
            }
            ')' if !quote => depth -= 1,
            ',' if !quote && depth == 0 => {
                end = i;
                break;
            }
            _ => {}
        }
    }
    let text = rest[..end].trim();
    // Stop before a following constraint keyword.
    let upper = text.to_ascii_uppercase();
    let cut = [
        " NOT NULL",
        " NULL",
        " PRIMARY KEY",
        " UNIQUE",
        " CHECK",
        " REFERENCES",
    ]
    .iter()
    .filter_map(|k| upper.find(k))
    .min()
    .unwrap_or(text.len());
    text[..cut].trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Catalog;

    #[test]
    fn tables_and_indexes_from_ddl() {
        let mut c = MemCatalog::new();
        c.apply_ddl(
            "CREATE TABLE t (a int PRIMARY KEY, b varchar(10) NOT NULL DEFAULT 'x', c numeric(5,2) DEFAULT (1 + 2), d text);
             CREATE TABLE u (x bigint, y int, PRIMARY KEY (x, y));
             CREATE INDEX t_b ON t (b, d);
             SELECT 1;",
        )
        .unwrap();
        let t = c.table("public", "t").unwrap();
        assert_eq!(t.primary_key, Some(vec![0]));
        assert_eq!(t.columns[1].ty.char_length(), Some(10));
        assert_eq!(t.columns[1].default.as_deref(), Some("'x'"));
        assert_eq!(t.columns[2].default.as_deref(), Some("(1 + 2)"));
        assert!(t.columns[1].not_null && !t.columns[3].not_null);
        assert_eq!(t.indexes[0].columns, vec![1, 3]);
        assert_eq!(
            c.table("public", "u").unwrap().primary_key,
            Some(vec![0, 1])
        );
    }

    #[test]
    fn schemas_unnamed_indexes_and_failures() {
        let mut c = MemCatalog::new();
        c.apply_ddl(
            "CREATE TABLE s.t (a serial UNIQUE, b bigserial CHECK (b > 0), c pg_catalog.int4, d float(10));
             CREATE INDEX ON s.t (c);",
        )
        .unwrap();
        let t = c.table("s", "t").unwrap();
        assert_eq!(t.indexes[0].name, "t_idx0");
        assert_eq!(t.indexes[0].columns, vec![2]);
        let code = |sql: &str| {
            MemCatalog::new()
                .apply_ddl(sql)
                .expect_err(sql)
                .code
                .as_str()
                .to_string()
        };
        assert_eq!(code("CREATE TABLE t (a int, PRIMARY KEY (z))"), "42703");
        assert_eq!(code("CREATE INDEX i ON missing (a)"), "42P01");
        assert_eq!(
            code("CREATE TABLE t (a int); CREATE INDEX i ON t (z)"),
            "42703"
        );
    }

    #[test]
    fn defaults_end_at_the_column_whatever_they_quote_or_nest() {
        let mut c = MemCatalog::new();
        c.apply_ddl(
            "CREATE TABLE t (a text DEFAULT 'a,b)', b int DEFAULT (1, 2) NOT NULL, \
             c int DEFAULT f(1, (2)), d int, UNIQUE (d))",
        )
        .unwrap();
        let t = c.table("public", "t").unwrap();
        let defaults: Vec<Option<&str>> = t.columns.iter().map(|c| c.default.as_deref()).collect();
        assert_eq!(
            defaults,
            [Some("'a,b)'"), Some("(1, 2)"), Some("f(1, (2))"), None]
        );
        c.apply_ddl("CREATE TABLE p (a text DEFAULT '(', b int)")
            .unwrap();
        let p = c.table("public", "p").unwrap();
        assert_eq!(p.columns[0].default.as_deref(), Some("'('"));
        // A table constraint other than a primary key is not one.
        assert_eq!(t.primary_key, None);
        // A schema-qualified type resolves in its schema.
        c.apply_ddl("CREATE TABLE q (x pg_catalog.int8)").unwrap();
        let q = c.table("public", "q").unwrap();
        assert_eq!(q.columns[0].ty.oid, crate::types::INT8);
        let e = c.apply_ddl("CREATE TABLE r (x public.int8)").unwrap_err();
        assert_eq!(e.code.as_str(), "42704");
    }
}
