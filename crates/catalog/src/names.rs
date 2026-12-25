//! Names Postgres makes up for keys and indexes (`indexcmds.c`).

/// `NAMEDATALEN` less the terminator.
const MAX: usize = 63;

/// `pg_mbcliplen`: the longest prefix of whole characters in `n` bytes.
fn clip(s: &str, n: usize) -> &str {
    let mut n = n.min(s.len());
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    &s[..n]
}

/// `makeObjectName`: `name1_name2_label`, the longer name cut until it fits.
fn object_name(name1: &str, name2: Option<&str>, label: &str) -> String {
    let overhead = 1 + label.len() + name2.map_or(0, |_| 1);
    let room = MAX.saturating_sub(overhead);
    let (mut a, mut b) = (name1.len(), name2.map_or(0, str::len));
    while a + b > room {
        if a > b {
            a -= 1;
        } else {
            b -= 1;
        }
    }
    let mut out = clip(name1, a).to_string();
    if let Some(n) = name2 {
        out.push('_');
        out.push_str(clip(n, b));
    }
    out.push('_');
    out.push_str(label);
    out
}

/// `ChooseRelationName`'s candidate number `pass` for `table`'s index with `label` (`pkey`,
/// `key` or `idx`) over `columns` (none for a primary key).
pub(crate) fn candidate(table: &str, columns: &[&str], label: &str, pass: u32) -> String {
    named(table, &index_columns(columns), label, pass)
}

/// The same for a foreign key, whose columns are not numbered (`ChooseForeignKeyConstraintNameAddition`).
pub(crate) fn candidate_foreign(table: &str, columns: &[&str], pass: u32) -> String {
    let names: Vec<String> = columns.iter().map(|c| c.to_string()).collect();
    named(table, &names, "fkey", pass)
}

/// `ChooseIndexColumnNames`: what an index over `columns` calls them, which numbers one that comes again.
pub fn index_columns(columns: &[&str]) -> Vec<String> {
    let mut names: Vec<String> = Vec::with_capacity(columns.len());
    for c in columns {
        let mut name = clip(c, MAX).to_string();
        for i in 1.. {
            if !names.contains(&name) {
                break;
            }
            let n = i.to_string();
            name = format!("{}{n}", clip(c, MAX - n.len()));
        }
        names.push(name);
    }
    names
}

fn named(table: &str, names: &[String], label: &str, pass: u32) -> String {
    // ChooseIndexNameAddition stops once the names fill one.
    let mut joined = String::new();
    for c in names {
        if !joined.is_empty() {
            joined.push('_');
        }
        joined.push_str(c);
        if joined.len() > MAX {
            break;
        }
    }
    let label = match pass {
        0 => label.to_string(),
        n => format!("{label}{n}"),
    };
    object_name(table, (!names.is_empty()).then_some(&*joined), &label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_cut_as_postgres_cuts_them() {
        assert_eq!(candidate("t", &[], "pkey", 0), "t_pkey");
        assert_eq!(candidate("t", &["a", "b"], "idx", 2), "t_a_b_idx2");
        assert_eq!(
            candidate("t", &["b", "b", "a", "b"], "idx", 0),
            "t_b_b1_a_b2_idx"
        );
        let (t, c) = ("t".repeat(63), "c".repeat(63));
        // Recorded from Postgres 17.12.
        assert_eq!(
            candidate(&t, &[&c], "idx", 0),
            format!("{}_{}_idx", "t".repeat(29), "c".repeat(29))
        );
        // Of two names as long, the second is cut first (`name1chars > name2chars`).
        assert_eq!(
            candidate(&t, &[&c], "idx", 1),
            format!("{}_{}_idx1", "t".repeat(29), "c".repeat(28))
        );
        assert_eq!(
            candidate(&t, &[], "pkey", 0),
            format!("{}_pkey", "t".repeat(58))
        );
        // A character is not cut in two.
        let e = "é".repeat(31);
        assert_eq!(
            candidate(&e, &["abcdef"], "key", 0),
            format!("{}_abcdef_key", "é".repeat(26))
        );
        assert_eq!(candidate(&e, &["abcde"], "key", 0).len(), 62);
    }
}
