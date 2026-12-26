//! Types by their names, those of the rows of tables among them.

use pscale_exec::error::{ExecError, Result, SqlState};
use pscale_exec::func::quote_ident;
use pscale_sql::types::{resolve_type_name, written};

use super::{Path, no_schema, refused};
use crate::directory::schema;
use crate::objects;

impl Path {
    /// The first type `name` in `schemas`: one of every database, or that of a table's rows.
    fn type_named(&self, schemas: &[u32], name: &str) -> Option<u32> {
        schemas.iter().find_map(|&s| {
            let mut fixed = objects::types().named(name);
            let of_rows = || self.directory.relation(&[s], name);
            let fixed = fixed.find(|t| t.schema == s).map(|t| t.oid);
            fixed.or_else(|| of_rows().filter(|&oid| self.directory.has_rows(oid)))
        })
    }

    /// `TypeIsVisible`; `None` if there is no type `oid`.
    pub(crate) fn type_is_visible(&self, oid: u32) -> Option<bool> {
        let visible = |name: &str| self.type_named(&self.schemas, name) == Some(oid);
        if let Some(t) = objects::types().get(oid) {
            return Some(visible(t.name));
        }
        let mut name = None;
        if self.directory.has_rows(oid) {
            let keep = |_, of: &str, _| name = Some(of.to_string());
            self.directory.named_relation(oid, &self.schemas, keep);
        }
        name.map(|name| visible(&name))
    }

    /// The type that `text` names (`parseTypeString`).
    pub(super) fn named_type(&self, text: &str) -> Result<u32> {
        let t = written::read(text).map_err(refused)?;
        let mut name = t.names.join(".");
        if t.array {
            name.push_str("[]");
        }
        let w = self.wanted(&t.names)?;
        if let [.., s, _] = &t.names[..]
            && schema(s).is_none()
        {
            return Err(no_schema(s));
        }
        let types = objects::types();
        let found = match self.type_named(&w.schemas, &w.name) {
            Some(oid) if t.array => match types.get(oid) {
                Some(t) => Some(t.element_and_array().1),
                None => {
                    let e = "the type of an array of rows of a table is not supported";
                    return Err(ExecError::new(SqlState::FeatureNotSupported, e));
                }
            },
            found => found,
        };
        let found = found.filter(|&oid| oid != 0);
        let oid = found.ok_or_else(|| {
            let e = format!("type \"{name}\" does not exist");
            ExecError::new(SqlState::UndefinedObject, e)
        })?;
        if !t.modifiers.is_empty() {
            let schema = t.names.len().checked_sub(2).map(|i| &*t.names[i]);
            resolve_type_name(schema, &w.name, &t.modifiers, false).map_err(|e| {
                if e.code != pscale_sql::SqlState::UNDEFINED_OBJECT {
                    return refused(e);
                }
                // It is there, and is the row type of a table.
                let e = format!(
                    "type modifier is not allowed for type \"{}\"",
                    t.names.join(".")
                );
                ExecError::new(SqlState::SyntaxError, e)
            })?;
        }
        Ok(oid)
    }

    /// `format_type_be`: appends what type `oid` is called; false if there is none.
    pub(crate) fn push_type(&self, oid: u32, out: &mut String) -> bool {
        let types = objects::types();
        let Some(t) = types.get(oid) else {
            let Some(visible) = self.type_is_visible(oid) else {
                return false;
            };
            return self
                .directory
                .named_relation(oid, &self.schemas, |schema, name, _| {
                    self.push_schema(visible, schema, out);
                    out.push_str(&quote_ident(name));
                });
        };
        let element = types.get(t.element_and_array().0);
        let t = element.unwrap_or(t);
        let written = match t.oid {
            1560 => "bit",
            16 => "boolean",
            1042 => "character",
            700 => "real",
            701 => "double precision",
            21 => "smallint",
            23 => "integer",
            20 => "bigint",
            1700 => "numeric",
            1186 => "interval",
            1083 => "time without time zone",
            1266 => "time with time zone",
            1114 => "timestamp without time zone",
            1184 => "timestamp with time zone",
            1562 => "bit varying",
            1043 => "character varying",
            114 => "json",
            _ => "",
        };
        if written.is_empty() {
            self.push_schema(self.type_is_visible(t.oid) == Some(true), t.schema, out);
            out.push_str(&quote_ident(t.name));
        } else {
            out.push_str(written);
        }
        if element.is_some() {
            out.push_str("[]");
        }
        true
    }
}
