//! `pg_options_to_table`: options of the form `name=value`.

use super::Args;
use crate::batch::Column;
use crate::error::{ExecError, Result, SqlState};
use crate::types::array::ArrayRef;
use crate::types::{Datum, SqlType};

pub(super) static COLUMNS: [(&str, SqlType); 2] = [
    ("option_name", SqlType::TEXT),
    ("option_value", SqlType::TEXT),
];

/// Appends up to `room` rows of the options from number `at` on.
pub(super) fn fill(
    at: &mut usize,
    args: Args<'_>,
    out: &mut [Column],
    room: usize,
) -> Result<usize> {
    let list = ArrayRef::of(args.columns[0].values.bytes(args.row));
    let mut n = 0;
    for option in list.datums().skip(*at).take(room) {
        let Datum::Text(option) = option else {
            let e = "null array element not allowed in this context";
            return Err(ExecError::new(SqlState::Source("22004"), e));
        };
        let (name, value) = match option.split_once('=') {
            Some((name, value)) => (name, Datum::Text(value.into())),
            None => (&*option, Datum::Null),
        };
        let row = [Datum::Text(name.into()), value];
        out.iter_mut().zip(&row).try_for_each(|(c, d)| c.push(d))?;
        n += 1;
    }
    *at += n;
    Ok(n)
}
