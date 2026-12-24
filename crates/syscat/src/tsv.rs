//! The files under `pg/`, as `scripts/pg-syscat.py` writes them.

use std::borrow::Cow;

/// A recorded table: its columns' names, and its rows as `COPY` writes them.
#[derive(Clone, Copy)]
pub(crate) struct Tsv {
    columns: &'static str,
    rows: &'static str,
}

/// One row of a [`Tsv`].
#[derive(Clone, Copy)]
pub(crate) struct Row(&'static str);

impl Tsv {
    pub(crate) const EMPTY: Tsv = Tsv {
        columns: "",
        rows: "",
    };

    /// The table that a file holds, behind a line that says what made it.
    pub(crate) fn new(file: &'static str) -> Tsv {
        let after = |s: &'static str| s.split_once('\n').unwrap_or((s, ""));
        let (columns, rows) = after(after(file).1);
        Tsv { columns, rows }
    }

    /// Where the column `name` is.
    pub(crate) fn column(self, name: &str) -> usize {
        let at = self.columns.split('\t').position(|c| c == name);
        at.unwrap_or(usize::MAX)
    }

    pub(crate) fn rows(self) -> impl Iterator<Item = Row> {
        self.rows.lines().map(Row)
    }
}

impl Row {
    /// The values, `None` for null.
    pub(crate) fn values(self) -> impl Iterator<Item = Option<Cow<'static, str>>> {
        self.0.split('\t').map(unescape)
    }

    /// The value of a column that has no null and nothing that is escaped.
    pub(crate) fn text(self, column: usize) -> &'static str {
        self.0.split('\t').nth(column).unwrap_or_default()
    }

    /// The values of `n` columns from this one on, with the tabs between them.
    pub(crate) fn several(self, column: usize, n: usize) -> &'static str {
        let mut tabs = self.0.match_indices('\t').map(|(at, _)| at);
        let from = match column.checked_sub(1) {
            None => 0,
            Some(i) => tabs.nth(i).map_or(self.0.len(), |at| at + 1),
        };
        let to = tabs.nth(n - 1).unwrap_or(self.0.len());
        &self.0[from..to]
    }

    /// Such a value as a number.
    pub(crate) fn number(self, column: usize) -> u32 {
        self.text(column).parse().unwrap_or_default()
    }
}

/// The value that `COPY` wrote as `s`.
pub(crate) fn unescape(s: &'static str) -> Option<Cow<'static, str>> {
    if s == "\\N" {
        return None;
    }
    if !s.contains('\\') {
        return Some(Cow::Borrowed(s));
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s.chars();
    while let Some(c) = rest.next() {
        out.push(match c {
            '\\' => match rest.next() {
                Some('t') => '\t',
                Some('n') => '\n',
                Some('r') => '\r',
                other => other.unwrap_or('\\'),
            },
            c => c,
        });
    }
    Some(Cow::Owned(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_reads_back_as_the_table_it_was_written_from() {
        let t = Tsv::new("# by hand\noid\tname\n1\ta\\tb\\\\n\\n\n2\t\\N\n3\t\n");
        let rows: Vec<Vec<_>> = t.rows().map(|r| r.values().collect()).collect();
        let text = |s: &'static str| Some(Cow::Borrowed(s));
        assert_eq!(rows[0], [text("1"), text("a\tb\\n\n")]);
        assert_eq!(rows[1..], [[text("2"), None], [text("3"), text("")]]);
        assert_eq!((t.column("name"), t.column("no")), (1, usize::MAX));
        assert_eq!(t.rows().map(|r| r.number(0)).sum::<u32>(), 6);
        assert_eq!(Row("a\tb\tc").several(0, 2), "a\tb");
        assert_eq!(Row("a\tb\tc").several(1, 2), "b\tc");
        assert_eq!(Row("a\tb\tc").several(2, 2), "c");
        assert_eq!(Tsv::EMPTY.rows().count(), 0);
    }
}
