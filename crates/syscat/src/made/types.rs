//! The row types of tables and views. One has the number of what it is of.

use pscale_exec::Result;
use pscale_exec::types::{Datum, TypeKind};

use super::relations::To;
use super::{Of, Wanted, char, schema, text};
use crate::objects::OWNER;

use Datum::{Bool, Int2, Int4, Null, Oid};

/// `record_in`, `record_out`, `record_recv` and `record_send`.
const FUNCTIONS: [u32; 4] = [2290, 2291, 2402, 2403];

pub(super) fn types(of: &Of<'_>, wanted: &Wanted, to: To<'_>) -> Result<()> {
    let tables = wanted.tables(of.catalog).into_iter();
    let tables = tables.map(|t| (t.def.id, &*t.def.name, &*t.def.schema));
    let views = wanted
        .views(of.catalog)
        .map(|v| (v.id, &*v.name, &*v.schema));
    for (id, name, of_schema) in tables.filter(|t| wanted.has(t.0)).chain(views) {
        let function = |oid: u32| Datum::Word(TypeKind::Regproc, oid.into());
        let [input, output, receive, send] = FUNCTIONS.map(function);
        to(&[
            Oid(id),
            text(name),
            Oid(schema(of_schema).unwrap_or_default()),
            Oid(OWNER),
            Int2(-1),
            Bool(false),
            char(b'c'),
            char(b'C'),
            Bool(false),
            Bool(true),
            char(b','),
            Oid(id),
            function(0),
            Oid(0),
            Oid(0),
            input,
            output,
            receive,
            send,
            function(0),
            function(0),
            function(0),
            char(b'd'),
            char(b'x'),
            Bool(false),
            Oid(0),
            Int4(-1),
            Int4(0),
            Oid(0),
            Null,
            Null,
            Null,
        ])?;
    }
    Ok(())
}
