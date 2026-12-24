//! The files under `pg/`, as `scripts/pg-syscat.py` writes them.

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_reads_back_as_the_table_it_was_written_from() {
        let t = Tsv::new("# by hand\noid\tname\tof\n1\ta\tb\n2\tc\t\n");
        let rows: Vec<Row> = t.rows().collect();
        assert_eq!((t.column("name"), t.column("no")), (1, usize::MAX));
        assert_eq!(
            (rows[0].text(1), rows[1].text(2), rows[1].text(9)),
            ("a", "", "")
        );
        assert_eq!((rows[1].number(0), rows[1].number(1)), (2, 0));
        assert_eq!(
            (rows[0].several(0, 2), rows[0].several(1, 2)),
            ("1\ta", "a\tb")
        );
        assert_eq!(rows[0].several(2, 2), "b");
    }
}
