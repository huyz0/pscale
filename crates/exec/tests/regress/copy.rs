//! `COPY t FROM :'filename'` (after `\set filename :abs_srcdir
//! '/data/<file>'`) and `COPY t FROM stdin` with its data: rows in
//! Postgres's text format, read through each column's input function.

use super::sql::{Ast, Stmt, Unsupported};

/// The data files the scripts load, copied from `src/test/regress/data/`.
const DATA: [(&str, &str); 3] = [
    ("agg.data", include_str!("pg17/data/agg.data")),
    ("onek.data", include_str!("pg17/data/onek.data")),
    ("tenk.data", include_str!("pg17/data/tenk.data")),
];

/// The file a `\set filename :abs_srcdir '/data/<file>'` names.
pub fn set_filename(text: &str) -> Option<String> {
    let rest = text.trim().strip_prefix("\\set filename ")?;
    let file = rest.rsplit('/').next()?.trim().trim_end_matches('\'');
    Some(file.to_string())
}

/// Parses a `COPY` statement; `filename` is the last `\set filename`.
/// Returns `None` for any other statement.
pub fn parse(text: &str, filename: Option<&str>) -> Option<Result<Stmt, Unsupported>> {
    let (head, data) = match text.split_once('\n') {
        Some((h, d)) if h.trim_end().ends_with(';') => (h, Some(d)),
        _ => (text, None),
    };
    let lower = head.trim().trim_end_matches(';').to_ascii_lowercase();
    let words: Vec<&str> = lower.split_whitespace().collect();
    if words.first() != Some(&"copy") {
        return None;
    }
    Some(statement(&words, data, filename))
}

fn statement(
    words: &[&str],
    data: Option<&str>,
    filename: Option<&str>,
) -> Result<Stmt, Unsupported> {
    let [_, table, "from", source, options @ ..] = words else {
        return Err("COPY form".into());
    };
    if table.contains('(') {
        return Err("COPY with a column list".into());
    }
    let null = match options {
        [] => "\\N".to_string(),
        ["null", s] if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') => {
            s[1..s.len() - 1].to_string()
        }
        _ => return Err("COPY options".into()),
    };
    let body = match (*source, data) {
        ("stdin", Some(d)) => d.strip_suffix("\\.").unwrap_or(d),
        (":'filename'", None) => {
            let file = filename.ok_or("COPY without \\set filename")?;
            DATA.iter()
                .find(|(n, _)| *n == file)
                .map(|(_, d)| *d)
                .ok_or_else(|| format!("data file {file}"))?
        }
        _ => return Err("COPY source".into()),
    };
    let rows = body
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| l.split('\t').map(|v| field(v, &null)).collect())
        .collect::<Result<_, Unsupported>>()?;
    Ok(Stmt::Insert(table.to_string(), None, rows))
}

/// One field: the null marker, or text with its backslash escapes read.
fn field(v: &str, null: &str) -> Result<Ast, Unsupported> {
    if v == null {
        return Ok(Ast::Null);
    }
    let mut out = String::with_capacity(v.len());
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('\\') => out.push('\\'),
            other => return Err(format!("COPY escape \\{other:?}")),
        }
    }
    Ok(Ast::Str(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_reads_files_stdin_and_escapes() {
        assert_eq!(
            set_filename("\\set filename :abs_srcdir '/data/agg.data'").as_deref(),
            Some("agg.data")
        );
        let Some(Ok(Stmt::Insert(t, None, rows))) =
            parse("COPY aggtest FROM :'filename';", Some("agg.data"))
        else {
            panic!("not parsed");
        };
        assert_eq!((t.as_str(), rows.len()), ("aggtest", 4));
        let Some(Ok(Stmt::Insert(_, _, rows))) =
            parse("COPY b FROM STDIN NULL 'null';\na\\tb\tnull\n\\.", None)
        else {
            panic!("not parsed");
        };
        assert_eq!(rows, vec![vec![Ast::Str("a\tb".into()), Ast::Null]]);
        assert!(parse("SELECT 1;", None).is_none());
        assert!(matches!(
            parse("COPY t FROM :'filename';", None),
            Some(Err(_))
        ));
        assert!(matches!(
            parse("COPY t FROM :'filename';", Some("x.data")),
            Some(Err(_))
        ));
        assert!(matches!(
            parse("COPY t (a) FROM stdin;\n1\n\\.", None),
            Some(Err(_))
        ));
        assert!(matches!(
            parse("COPY t FROM stdin;\n\\x\n\\.", None),
            Some(Err(_))
        ));
    }
}
