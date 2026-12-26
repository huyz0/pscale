//! `pg_get_indexdef` and `pg_get_constraintdef`.

use std::sync::OnceLock;

use pscale_exec::error::Result;
use pscale_exec::func::quote_ident;
use pscale_exec::scalar::Style;
use pscale_sql::shown_constraint;

use super::exprs::{check_of, inner};
use super::{Texts, recorded};
use crate::files;
use crate::made::{self, class};
use crate::names::Path;
use crate::objects;
use crate::tables;

/// An index as its definition shows it.
struct Index {
    name: String,
    /// The schema and the name of its table, and the table's number.
    schema: u32,
    table: String,
    of: u32,
    unique: bool,
    primary: bool,
    method: &'static str,
    keys: Vec<Key>,
    /// Its included columns.
    included: Vec<Key>,
    /// `name=value`, with commas between them.
    options: Option<String>,
    /// Whether its table is divided, whose partitions have indexes of their own.
    divided: bool,
}

struct Key {
    /// The number of its column in the table, 0 for an expression.
    number: i16,
    /// Its column in quotes if it needs them, or an expression.
    text: String,
    /// The operator class, if it is not the type's own.
    class: Option<u32>,
    /// `pg_index.indoption`: 1 for descending, 2 for nulls first.
    order: u8,
}

/// An access method's name.
fn method(oid: u32) -> &'static str {
    static ALL: OnceLock<Vec<(u32, &'static str)>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        let (f, rows) = files::rows("pg_am");
        let [oid, name] = ["oid", "amname"].map(|c| f.column(c));
        rows.map(|r| (r.number(oid), r.text(name))).collect()
    });
    all.iter().find(|m| m.0 == oid).map_or("", |m| m.1)
}

/// The index `oid` of a system table.
fn built_in(oid: u32) -> Option<Index> {
    let (f, mut rows) = files::rows("pg_index");
    let at = f.column("indexrelid");
    let row = rows.find(|r| r.number(at) == oid)?;
    let of = row.number(f.column("indrelid"));
    let (o, table) = (
        objects::relations().get(oid)?,
        objects::relations().get(of)?,
    );
    let numbers = |name| {
        row.text(f.column(name))
            .split(' ')
            .flat_map(str::parse::<u32>)
    };
    let columns = &tables::by_id(of.into())?.def.columns;
    // Every index of a system table is a B-tree.
    let btree = 403;
    let keys = numbers("indkey")
        .zip(numbers("indclass"))
        .zip(numbers("indoption"));
    let keys = keys.filter_map(|((n, given), order)| {
        let c = columns.get(n as usize - 1)?;
        Some(Key {
            number: n as i16,
            text: quote_ident(&c.name),
            class: Some(given).filter(|g| *g != class(btree, c.ty.oid, None)),
            order: order as u8,
        })
    });
    Some(Index {
        name: o.name.to_string(),
        schema: table.schema,
        table: table.name.to_string(),
        of,
        unique: row.text(f.column("indisunique")) == "true",
        primary: row.text(f.column("indisprimary")) == "true",
        method: method(btree),
        keys: keys.collect(),
        included: Vec::new(),
        options: None,
        divided: false,
    })
}

impl Path {
    /// `_pg_index_position`: where column `number` of its table is in the index `oid`.
    pub(super) fn index_position(&self, oid: u32, number: i16) -> Option<i32> {
        let i = self.found_index(oid, false)?;
        let mut all = i.keys.iter().chain(&i.included);
        let at = all.position(|k| k.number == number)?;
        Some(at as i32 + 1)
    }

    /// The index `oid`, its expressions `pretty` or not.
    fn found_index(&self, oid: u32, pretty: bool) -> Option<Index> {
        if oid < tables::FIRST_OWN {
            return built_in(oid);
        }
        let seen = self.directory.seen()?;
        let t = seen.table_of(oid)?;
        let i = made::indexes(t).find(|i| i.id == oid)?;
        let key = |((&c, ty), given): ((&usize, u32), u32)| {
            let expression = i.expression(t, pretty);
            Key {
                number: if expression.is_some() { 0 } else { t.attnum(c) },
                text: expression.unwrap_or_else(|| quote_ident(&t.def.columns[c].name)),
                class: Some(given).filter(|g| *g != class(i.method, ty, None)),
                order: 0,
            }
        };
        let included = |&c: &usize| Key {
            number: t.attnum(c),
            text: quote_ident(&t.def.columns[c].name),
            class: None,
            order: 0,
        };
        Some(Index {
            name: i.name.to_string(),
            schema: self.directory.schema(&t.def.schema)?,
            table: t.def.name.clone(),
            of: t.def.id,
            unique: i.unique,
            primary: i.primary,
            method: method(i.method),
            keys: { i.columns.iter().zip(i.types(t)) }
                .zip(i.classes(t))
                .map(key)
                .collect(),
            included: i.columns[i.keys..].iter().map(included).collect(),
            options: i.options.clone(),
            divided: t.is_divided(),
        })
    }

    /// `pg_get_indexdef`: the whole, or the column `n` of it if that is not 0.
    pub(super) fn index(&self, oid: u32, n: i32, pretty: bool) -> Option<String> {
        let i = self.found_index(oid, pretty)?;
        if n != 0 {
            let mut all = i.keys.iter().chain(&i.included);
            let key = usize::try_from(n - 1).ok().and_then(|n| all.nth(n));
            return Some(key.map(|k| k.text.clone()).unwrap_or_default());
        }
        let unique = if i.unique { "UNIQUE " } else { "" };
        let mut out = format!("CREATE {unique}INDEX {} ON ", quote_ident(&i.name));
        if i.divided {
            out.push_str("ONLY ");
        }
        let visible = || self.directory.relation(&self.schemas(), &i.table) == Some(i.of);
        self.push_schema(pretty && visible(), i.schema, &mut out);
        out.push_str(&format!("{} USING {} (", quote_ident(&i.table), i.method));
        for (n, k) in i.keys.iter().enumerate() {
            if n > 0 {
                out.push_str(", ");
            }
            out.push_str(&k.text);
            if let Some(o) = k.class.and_then(|c| objects::classes().get(c)) {
                out.push(' ');
                self.push_schema(
                    self.is_visible(objects::classes(), o, true),
                    o.schema,
                    &mut out,
                );
                out.push_str(&quote_ident(o.name));
            }
            out.push_str(match k.order {
                0 => "",
                1 => " DESC NULLS LAST",
                2 => " NULLS FIRST",
                _ => " DESC",
            });
        }
        out.push(')');
        if !i.included.is_empty() {
            let included: Vec<&str> = i.included.iter().map(|k| &*k.text).collect();
            out.push_str(&format!(" INCLUDE ({})", included.join(", ")));
        }
        if let Some(options) = &i.options {
            let each = options.split(',').filter_map(|o| o.split_once('='));
            // `flatten_reloptions`.
            let each = each.map(|(name, v)| match quote_ident(v) == v {
                true => format!("{name}={v}"),
                false => format!("{name}='{v}'"),
            });
            let each: Vec<String> = each.collect();
            out.push_str(&format!(" WITH ({})", each.join(", ")));
        }
        Some(out)
    }

    /// `pg_get_constraintdef`.
    pub(super) fn constraint(
        &self,
        oid: u32,
        style: &Style,
        pretty: bool,
    ) -> Result<Option<String>> {
        if let Some(key) = self.key(oid) {
            return Ok(Some(key));
        }
        if let Some(key) = self.foreign(oid) {
            return Ok(Some(key));
        }
        let seen = self.directory.seen();
        let found = seen.as_deref().and_then(|s| check_of(s, oid));
        found
            .map(|(t, c)| shown_constraint(&t.def, c, style, pretty).map_err(inner))
            .transpose()
    }

    /// The same of one that is no `CHECK` of the database's own.
    fn key(&self, oid: u32) -> Option<String> {
        static CHECKS: OnceLock<Texts> = OnceLock::new();
        if let Some(check) = recorded(("checks", "definition"), &CHECKS, oid) {
            return Some(check.to_string());
        }
        let index = if oid < tables::FIRST_OWN {
            let (f, mut rows) = files::rows("pg_constraint");
            let at = f.column("oid");
            let row = rows.find(|r| r.number(at) == oid)?;
            built_in(row.number(f.column("conindid")))?
        } else {
            // An index's constraint has its number.
            let seen = self.directory.seen()?;
            let t = seen.table_of(oid)?;
            made::indexes(t).find(|i| i.id == oid && i.constraint)?;
            self.found_index(oid, false)?
        };
        let keys: Vec<String> = index.keys.iter().map(|k| k.text.clone()).collect();
        let what = if index.primary {
            "PRIMARY KEY"
        } else {
            "UNIQUE"
        };
        Some(format!("{what} ({})", keys.join(", ")))
    }
}
