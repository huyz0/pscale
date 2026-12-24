//! Which relations the expressions of a table name by their numbers (`recordDependencyOnExpr`).

use crate::bind::{bind_check, bind_default, stored};
use crate::catalog::{MemCatalog, TableDef};
use crate::error::SqlResult;
use crate::ir::{Expr, Value};
use crate::plan::literals;
use crate::types::REGCLASS;

/// The least number of a relation that is not the system's.
const FIRST: u32 = 16_384;

/// A relation that an expression of a table names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Use {
    /// The relation.
    pub of: u32,
    /// The ordinal of the column whose default it is, or the id of the `CHECK`, which is no ordinal.
    pub part: u32,
}

/// What the defaults and checks of `table` name, each once for a part.
pub fn uses(table: &TableDef) -> SqlResult<Vec<Use>> {
    // A number stands in quotes in the text of a definition.
    let may = |text: &str| {
        let after = text.split('\'').skip(1);
        { after }.any(|t| t.starts_with(|c: char| c.is_ascii_digit()))
    };
    let mut out = Vec::new();
    for (part, c) in (0..).zip(&table.columns) {
        if let Some(text) = c.default.as_ref().filter(|t| may(t)) {
            named(
                bind_default("", &stored(text, &c.name)?, c)?,
                part,
                &mut out,
            );
        }
    }
    for c in table.checks.iter().filter(|c| may(&c.expr)) {
        let condition = stored(&c.expr, &c.name)?;
        named(
            bind_check(&MemCatalog::new(), "", &condition, table)?,
            c.id,
            &mut out,
        );
    }
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

fn named(mut e: Expr, part: u32, out: &mut Vec<Use>) {
    for slot in literals(&mut e) {
        if slot.ty.oid == REGCLASS
            && let Value::Str(text) = &slot.value
            && let Some(of) = text.parse().ok().filter(|of| *of >= FIRST)
        {
            out.push(Use { of, part });
        }
    }
}
