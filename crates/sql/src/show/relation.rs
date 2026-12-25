//! Relations of a view's query by the names that they have today (`generate_relation_name`).

use pscale_exec::func::quote_ident;

use super::Printer;
use super::query::About;
use crate::error::SqlResult;

impl Printer<'_> {
    /// `generate_relation_name`.
    pub(super) fn relation(&mut self, schema: &str, name: &str) -> SqlResult<()> {
        let about = self.about()?;
        let hidden = self.levels.iter().any(|l| l.withs.contains(&name));
        let shown = about.relation_name(schema, name, hidden);
        self.push(&shown);
        Ok(())
    }

    /// The relation that the text `s` names in the view's query, as it is called today.
    pub(super) fn relation_named(&self, s: &str) -> Option<String> {
        let about = self.about.as_ref()?;
        let id = match s.parse::<u32>() {
            Ok(id) => id,
            Err(_) => about.id_of(s)?,
        };
        let (schema, name) = about.catalog.name_of(id)?;
        Some(about.relation_name(&schema, &name, false))
    }

    /// The list `s` of relations, which are numbers in a stored query, as they are called today.
    pub(super) fn relations_in(&self, s: &str) -> Option<String> {
        self.about.as_ref()?;
        // What lies before has the bounds.
        let from = s.find('=').map_or(0, |at| at + 1);
        let mut out = s[..from].to_string();
        for part in s[from..].split_inclusive(['{', '}', ',']) {
            let id = part.trim_end_matches(['{', '}', ',']);
            match self.relation_named(id).filter(|_| id != "0") {
                Some(name) if name.contains(['"', ' ', ',', '{', '}', '\\']) => {
                    let name = name.replace('\\', "\\\\").replace('"', "\\\"");
                    out.push_str(&format!("\"{name}\""));
                }
                Some(name) => out.push_str(&name),
                None => out.push_str(id),
            }
            out.push_str(&part[id.len()..]);
        }
        Some(out)
    }
}

impl About<'_> {
    /// The number of the relation that the view's query calls `s`.
    fn id_of(&self, s: &str) -> Option<u32> {
        let names = crate::qualified::qualified(s)?;
        let (name, before) = names.split_last()?;
        let schema = before.last().map_or("", String::as_str);
        let mut stood_for = self.view.stood_for.iter();
        if let Some(f) = stood_for.find(|f| f.schema == schema && f.name == *name) {
            return Some(f.id);
        }
        match schema {
            "" => {
                let mut path = self.view.search_path.iter();
                path.find_map(|s| self.catalog.relation_id(s, name))
            }
            _ => self.catalog.relation_id(schema, name),
        }
    }

    /// `schema.name`, or `name` alone where the reader finds the relation by it, unless it is `hidden`.
    fn relation_name(&self, schema: &str, name: &str, hidden: bool) -> String {
        const FIRST: &str = "pg_catalog";
        let path = self.path.iter().map(String::as_str);
        let first = (!self.path.iter().any(|s| s == FIRST)).then_some(FIRST);
        let mut path = first.into_iter().chain(path);
        let found = path.find(|s| *s == schema || self.catalog.relation_id(s, name).is_some());
        match hidden || found != Some(schema) {
            true => format!("{}.{}", quote_ident(schema), quote_ident(name)),
            false => quote_ident(name),
        }
    }
}
