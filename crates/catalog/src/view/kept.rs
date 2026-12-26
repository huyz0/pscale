//! How the rows of a view have the names in it, and what it needs.

use pscale_exec::types::Datum;
use pscale_sql::Needed;

use crate::Error;
use crate::stored::{VIEW_USES, corrupt, text};

/// `all` as one text, from which [`apart`] gets each whatever is in it.
pub(super) fn together<'a>(all: impl IntoIterator<Item = &'a str>) -> Datum {
    let mut out = String::new();
    for one in all {
        out.push_str(&one.len().to_string());
        out.push(':');
        out.push_str(one);
    }
    text(&out)
}

pub(super) fn apart(mut all: &str) -> Result<Vec<&str>, Error> {
    let mut out = Vec::new();
    while !all.is_empty() {
        let (len, rest) = all.split_once(':').ok_or_else(corrupt)?;
        let len = len.parse().map_err(|_| corrupt())?;
        let (one, rest) = rest.split_at_checked(len).ok_or_else(corrupt)?;
        out.push(one);
        all = rest;
    }
    Ok(out)
}

pub(super) fn search_path(all: &str) -> Result<Vec<String>, Error> {
    Ok(apart(all)?.into_iter().map(String::from).collect())
}

/// The last column of a row of [`USES`](super::USES) for what a view needs of a relation.
pub(crate) fn part_of(needed: Needed) -> Result<u64, Error> {
    let part = match needed {
        Needed::Whole => 0,
        Needed::Key => u32::MAX,
        Needed::Column(at) => u32::try_from(at + 1).map_err(|_| corrupt())?,
    };
    Ok(VIEW_USES + u64::from(part))
}

/// What a view needs by the last column of such a row; none in a row that is not a view's.
pub(super) fn needed_as(part: u64) -> Result<Option<Needed>, Error> {
    let Some(part) = part.checked_sub(VIEW_USES) else {
        return Ok(None);
    };
    Ok(Some(match u32::try_from(part).map_err(|_| corrupt())? {
        0 => Needed::Whole,
        u32::MAX => Needed::Key,
        n => Needed::Column(n as usize - 1),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_put_together_and_taken_apart() {
        for all in [
            vec![],
            vec![""],
            vec!["", ""],
            vec!["a", "1:b", "", "é:", "12"],
        ] {
            let Datum::Text(one) = together(all.iter().copied()) else {
                panic!("a text");
            };
            assert_eq!(apart(&one).unwrap(), all);
        }
        for bad in ["a", "2:a", "1:é", ":", "-1:a", "1:ab"] {
            assert!(apart(bad).is_err(), "{bad}");
        }
    }
}
