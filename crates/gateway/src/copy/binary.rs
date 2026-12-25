//! The rows of a binary `COPY FROM` (`copyfromparse.c`): a header, then for each row the number of
//! its values and each with its length.

use pscale_wire::PgError;

use crate::error::{Failure, Result};

/// What a binary file begins with.
pub(super) const SIGNATURE: &[u8; 11] = b"PGCOPY\n\xff\r\n\0";

/// The next row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Row {
    /// Its end has not come yet.
    Partial,
    /// So many bytes are no row, but the header.
    Pass(usize),
    /// It has so many bytes.
    Whole(usize),
    /// There is none.
    None,
}

/// Finds rows.
#[derive(Debug, Default)]
pub(super) struct Rows {
    /// The header was read, but for so many bytes of it.
    started: Option<usize>,
    /// The mark that ends the rows was read.
    over: bool,
}

pub(super) fn bad(message: impl Into<String>) -> Failure {
    PgError::error(*b"22P04", message.into()).into()
}

fn int(input: &[u8], at: usize) -> Option<i32> {
    let b = input.get(at..)?.first_chunk()?;
    Some(i32::from_be_bytes(*b))
}

fn count(input: &[u8]) -> Option<i16> {
    Some(i16::from_be_bytes(*input.first_chunk()?))
}

impl Rows {
    /// Whether not all of the header was read: what is wrong in it is wrong on no line.
    pub(super) fn is_in_header(&self) -> bool {
        self.started != Some(0)
    }

    /// The first row of `input`, of which all has come if `ended`.
    pub(super) fn next(&mut self, input: &[u8], ended: bool) -> Result<Row> {
        let Some(left) = &mut self.started else {
            return self.header(input, ended);
        };
        if *left > 0 {
            if input.is_empty() && ended {
                return Err(bad("invalid COPY file header (wrong length)"));
            }
            let n = input.len().min(*left);
            *left -= n;
            return Ok(if n == 0 { Row::Partial } else { Row::Pass(n) });
        }
        let waits = if ended { Row::None } else { Row::Partial };
        if self.over {
            return match input.is_empty() {
                true => Ok(waits),
                false => Err(bad("received copy data after EOF marker")),
            };
        }
        let Some(n) = count(input) else {
            return Ok(waits);
        };
        if n == -1 {
            self.over = true;
            return Ok(Row::Pass(2));
        }
        let mut at = 2;
        for _ in 0..n {
            match int(input, at) {
                Some(len) => at += 4 + usize::try_from(len).unwrap_or(0),
                None if ended => return Ok(Row::Whole(input.len())),
                None => return Ok(Row::Partial),
            }
        }
        Ok(match at <= input.len() {
            true => Row::Whole(at),
            false if ended => Row::Whole(input.len()),
            false => Row::Partial,
        })
    }

    /// `ReceiveCopyBinaryHeader`.
    fn header(&mut self, input: &[u8], ended: bool) -> Result<Row> {
        let end = SIGNATURE.len();
        if input.len() < end + 8 && !ended {
            return Ok(Row::Partial);
        }
        if !input.starts_with(SIGNATURE) {
            return Err(bad("COPY file signature not recognized"));
        }
        let Some(flags) = int(input, end) else {
            return Err(bad("invalid COPY file header (missing flags)"));
        };
        if flags & 1 << 16 != 0 {
            return Err(bad("invalid COPY file header (WITH OIDS)"));
        }
        if flags >> 16 != 0 {
            return Err(bad("unrecognized critical flags in COPY file header"));
        }
        let more = int(input, end + 4).and_then(|n| usize::try_from(n).ok());
        let Some(more) = more else {
            return Err(bad("invalid COPY file header (missing length)"));
        };
        self.started = Some(more);
        Ok(Row::Pass(end + 8))
    }
}

/// Checks that `row` says it has `expected` values.
pub(super) fn check_count(row: &[u8], expected: usize) -> Result<()> {
    let n = count(row).unwrap_or(0);
    if usize::try_from(n) != Ok(expected) {
        let e = format!("row field count is {n}, expected {expected}");
        return Err(bad(e));
    }
    Ok(())
}

/// The value of `row` at `at`, `None` for a null; moves `at` behind it.
pub(super) fn value<'a>(row: &'a [u8], at: &mut usize) -> Result<Option<&'a [u8]>> {
    let ended = || bad("unexpected EOF in COPY data");
    let len = int(row, *at).ok_or_else(ended)?;
    *at += 4;
    if len == -1 {
        return Ok(None);
    }
    let len = usize::try_from(len).map_err(|_| bad("invalid field size"))?;
    let value = row.get(*at..*at + len).ok_or_else(ended)?;
    *at += len;
    Ok(Some(value))
}
