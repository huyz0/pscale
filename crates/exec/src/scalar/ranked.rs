//! `bm25query` as a value: the words to rank texts by, and by which index if one is named. Its text, which
//! is also how it is kept, is `index:words`, or the words alone; those with a colon have one more
//! before them, as they would say an index otherwise.

use crate::error::{ExecError, Result, SqlState};
use crate::types::Datum;

/// The index that a query names, if it does, and its words.
pub fn parts(query: &str) -> (Option<&str>, &str) {
    match query.split_once(':') {
        Some(("", words)) => (None, words),
        Some((index, words)) => (Some(index), words),
        None => (None, query),
    }
}

/// Appends the query for these words.
pub(crate) fn write(index: Option<&str>, words: &str, out: &mut Vec<u8>) {
    if index.is_some() || words.contains(':') {
        out.extend_from_slice(index.unwrap_or_default().as_bytes());
        out.push(b':');
    }
    out.extend_from_slice(words.as_bytes());
}

/// The value that `text` says.
pub(crate) fn read(text: &str) -> Datum {
    match text.strip_prefix(':') {
        Some(words) if !words.contains(':') => Datum::Text(words.into()),
        _ => Datum::Text(text.into()),
    }
}

/// The words of a query for the index `by`, which is empty where texts are ranked without one.
pub(crate) fn words<'q>(query: &'q str, by: &str) -> Result<&'q str> {
    match parts(query) {
        (Some(index), _) if index != by => {
            let e =
                format!("the bm25query is for index \"{index}\", by which nothing is ranked here");
            let hint = "Name the index in a constant, as in to_bm25query('words', 'index').";
            Err(ExecError::new(SqlState::InvalidParameterValue, e).with_hint(hint))
        }
        (_, words) => Ok(words),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_is_read_as_it_is_written() {
        for (index, words, text) in [
            (None, "big cat", "big cat"),
            (None, "a:b", ":a:b"),
            (None, "", ""),
            (None, ":", "::"),
            (Some("i"), "big cat", "i:big cat"),
            (Some("i"), "a:b", "i:a:b"),
            (Some("i"), "", "i:"),
        ] {
            let mut out = Vec::new();
            write(index, words, &mut out);
            assert_eq!(out, text.as_bytes());
            assert_eq!(parts(text), (index, words));
            assert_eq!(read(text), Datum::Text(text.into()));
        }
        assert_eq!(read(":cat"), Datum::Text("cat".into()));
    }

    #[test]
    fn a_query_is_for_the_index_it_names() {
        assert_eq!(words("i:a", "i").unwrap(), "a");
        assert_eq!(words("a", "i").unwrap(), "a");
        assert_eq!(words(":a:b", "").unwrap(), "a:b");
        for by in ["", "k"] {
            assert_eq!(words("i:a", by).unwrap_err().state.code(), "22023");
        }
    }
}
