//! What `ON DELETE` and `ON UPDATE` do to the rows that refer to one that is gone: statements as Postgres
//! runs them, but for all rows at once where they can be.

use std::fmt::Write as _;
use std::sync::Arc;

use pscale_catalog::Table;
use pscale_exec::func::quote_ident;
use pscale_exec::types::array::{Dim, build};
use pscale_exec::types::{Datum, SqlType as Kind};
use pscale_sql::cache::Prepared;
use pscale_sql::foreign::{ForeignKey, RefAction};
use pscale_sql::plan::Program;
use pscale_sql::plan::program::Write;
use pscale_sql::types::{BPCHAR, SqlType, array_type_or_error, type_name};
use pscale_sql::{Catalog, SqlError};

use super::fire::{After, Gone};
use super::keying::{converted, is_direct_pair};
use super::words::{conditions, only, quoted, statement};
use crate::dml;
use crate::error::{Failure, Result};
use crate::guc::follow;
use crate::planning::planning;
use crate::see::Seen;
use crate::session::Session;

/// How many keys one statement is about at most.
const AT_ONCE: usize = 1_024;

/// A statement, and the values of its parameters with their types.
#[derive(Default)]
struct Text {
    sql: String,
    types: Vec<SqlType>,
    values: Vec<Datum>,
}

impl Text {
    fn add(&mut self, ty: SqlType, v: Datum) -> String {
        self.types.push(SqlType::new(ty.oid));
        self.values.push(v);
        format!("${}", self.types.len())
    }
}

/// What an action is about.
pub(super) struct Act<'a> {
    pub(super) key: &'a ForeignKey,
    pub(super) action: RefAction,
    /// Whether the rows referred to are deleted, not changed.
    pub(super) deletes: bool,
    pub(super) child: &'a Table,
    pub(super) parent: &'a Table,
    /// The columns of `parent` whose values are at hand.
    pub(super) of: &'a [usize],
}

impl Act<'_> {
    /// Whether one statement may be about several keys.
    fn is_shared(&self) -> bool {
        // Arrays of arrays are no type.
        let is_listed = |at| array_type_or_error(self.compared(at).0.oid).is_ok();
        self.key.columns.len() == 1
            && (self.deletes || self.action != RefAction::Cascade)
            && is_listed(0)
    }

    /// The type in which the values of the `at`th column are compared, and whether it is that of the column
    /// that refers.
    fn compared(&self, at: usize) -> (SqlType, bool) {
        let (c, key) = (self.key.columns[at], self.key.keys[at]);
        let (child, parent) = (&self.child.rows.columns[c], &self.parent.rows.columns[key]);
        match is_direct_pair(parent.ty, child.ty) {
            true => (self.child.def.columns[c].ty, true),
            false => (self.parent.def.columns[key].ty, false),
        }
    }

    /// The columns that it sets.
    fn sets(&self) -> &[usize] {
        match self.deletes && !self.key.set.is_empty() {
            true => &self.key.set,
            false => &self.key.columns,
        }
    }

    fn value<'g>(&self, of: &'g [Datum], key: usize) -> &'g Datum {
        let at = self.of.iter().position(|c| *c == key);
        at.map_or(&Datum::Null, |at| &of[at])
    }

    /// The statement for the rows that refer to `gone`; none if no row can.
    fn text(&self, st: &Session, gone: &[&Gone]) -> Result<Option<Text>> {
        let (k, env) = (self.key, st.env());
        let mut out = Text::default();
        let name = |c: usize| quote_ident(&self.child.def.columns[c].name);
        let of = |def: &pscale_sql::TableDef| {
            format!("{}.{}", quote_ident(&def.schema), quote_ident(&def.name))
        };
        let table = of(&self.child.def);
        if self.deletes && self.action == RefAction::Cascade {
            let _ = write!(out.sql, "DELETE FROM {table}");
        } else {
            let mut set = Vec::new();
            for c in self.sets() {
                let to = match self.action {
                    RefAction::SetNull => "NULL".to_string(),
                    RefAction::SetDefault => "DEFAULT".to_string(),
                    _ => {
                        let at = k.columns.iter().position(|o| o == c).unwrap_or_default();
                        let new = gone.first().and_then(|g| g.new.as_deref());
                        let new = new.map_or(&Datum::Null, |new| self.value(new, k.keys[at]));
                        let ty = self.parent.def.columns[k.keys[at]].ty;
                        out.add(ty, new.clone())
                    }
                };
                set.push(format!("{} = {to}", name(*c)));
            }
            let _ = write!(out.sql, "UPDATE {table} SET {}", set.join(", "));
        }
        for (i, (c, key)) in k.columns.iter().zip(&k.keys).enumerate() {
            let types = (
                self.parent.rows.columns[*key].ty,
                self.child.rows.columns[*c].ty,
            );
            let (ty, direct) = self.compared(i);
            let mut all = Vec::with_capacity(gone.len());
            for g in gone {
                let v = self.value(&g.old, *key);
                all.extend(match direct {
                    true => converted(v, types, &env)?,
                    false => Some(v.clone()),
                });
            }
            if all.is_empty() {
                return Ok(None);
            }
            let kind = if direct { types.1 } else { types.0 };
            let one = match direct {
                true => name(*c),
                false if ty.oid == BPCHAR => format!("CAST({} AS bpchar)", name(*c)),
                false => format!("CAST({} AS {})", name(*c), type_name(ty.oid)),
            };
            let word = if i == 0 { " WHERE" } else { " AND" };
            let test = match all.len() {
                1 => format!("= {}", out.add(ty, all.remove(0))),
                _ => {
                    let ty = SqlType::new(array_type_or_error(ty.oid)?);
                    format!("= ANY ({})", out.add(ty, list(kind, all)?))
                }
            };
            let _ = write!(out.sql, "{word} {one} {test}");
        }
        Ok(Some(out))
    }

    /// `e` is an error of the statement.
    pub(super) fn told(&self, Failure(mut e): Failure) -> Failure {
        e.context.get_or_insert_with(|| self.context().into());
        Failure(e)
    }

    /// The statement as Postgres words it, of which an error of it tells.
    fn context(&self) -> String {
        let table = only(self.child);
        let mut n = 0;
        let sql = if self.deletes && self.action == RefAction::Cascade {
            format!("DELETE FROM {table}")
        } else {
            let set = self.sets().iter().map(|c| {
                let to = match self.action {
                    RefAction::SetNull => "NULL".to_string(),
                    RefAction::SetDefault => "DEFAULT".to_string(),
                    _ => {
                        n += 1;
                        format!("${n}")
                    }
                };
                format!("{} = {to}", quoted(&self.child.def.columns[*c].name))
            });
            let set: Vec<String> = set.collect();
            format!("UPDATE {table} SET {}", set.join(", "))
        };
        statement(&(sql + &conditions(self.key, (self.child, self.parent), false, n + 1)))
    }
}

/// An array of `all`, of type `kind`.
fn list(kind: Kind, all: Vec<Datum>) -> Result<Datum> {
    let dims = [Dim {
        len: all.len() as i32,
        lower: 1,
    }];
    let mut all = all.into_iter();
    let each = |_| Ok::<_, pscale_exec::ExecError>(all.next().unwrap_or(Datum::Null));
    Ok(Datum::Array(build(kind.kind, &dims, each)?))
}

impl Session {
    /// Does to the rows that refer to `gone` what `act` says; `after` gets what follows from that.
    pub(super) async fn act(
        &mut self,
        seen: &mut Option<Seen>,
        act: &Act<'_>,
        gone: &[&Gone],
        after: &mut Vec<After>,
    ) -> Result<()> {
        let size = if act.is_shared() { AT_ONCE } else { 1 };
        for some in gone.chunks(size) {
            let Some(text) = act.text(self, some)? else {
                continue;
            };
            let mut now = match seen.take() {
                Some(now) => now,
                None => self.see().await?,
            };
            let planned = self.own_write(&now, &text);
            let (write, literals) = planned.map_err(|e| act.told(e))?;
            let params = text.values.into_iter().chain(literals.iter().cloned());
            let st = self.statement(&mut now, params.collect());
            self.lend();
            let wrote = Box::pin(dml::write(&st, &write, act.child, &mut self.list, None)).await;
            self.list.finish();
            let wrote = wrote.map_err(|e| act.told(e))?;
            self.take_back();
            self.db
                .advice
                .wrote(write.table.id, wrote.count, &write.kind);
            after.extend(wrote.after);
        }
        Ok(())
    }

    /// The plan of a statement of the server's own, and the values of its literals.
    fn own_write(&mut self, seen: &Seen, text: &Text) -> Result<(Arc<Write>, Vec<Datum>)> {
        let shared = !self.block.catalog.is_private();
        follow(&mut self.key, self.gucs.get());
        self.key.catalog_version = seen.catalog.version();
        let found = match shared {
            true => self.plans().prepared(&self.key, &text.sql, &text.types),
            false => None,
        };
        let common = self
            .common(&seen.catalog)
            .filter(|_| shared && found.is_none());
        let of = &self.sized(seen);
        let lent = match common {
            Some(c) => {
                let what = (&self.key, &*text.sql, &*text.types);
                c.prepare(what, &self.db.plans, of, &self.env())?
            }
            None => None,
        };
        let planned = match (found, lent) {
            (Some(found), _) => found.prepare(&self.env())?,
            (None, Some(lent)) => lent,
            (None, None) => {
                let (d, env) = (self.gucs.get(), self.env());
                let new = planning(&text.sql, || {
                    Prepared::new(of, &d.bind, &d.plan, &text.sql, &text.types, &env)
                })?;
                if shared {
                    self.keep(&self.key, &new, &seen.catalog);
                }
                new
            }
        };
        match planned.program()? {
            (Program::Write(w), literals) => Ok((Arc::clone(w), literals.to_vec())),
            _ => Err(SqlError::internal("a foreign key's action that does not write").into()),
        }
    }
}
