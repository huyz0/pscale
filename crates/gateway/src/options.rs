//! The startup message's `options`: `-c name=value` and `--name=value`, as a server's command
//! line would have them (`pg_split_opts`, `process_postgres_switches`).

use pscale_wire::PgError;

use crate::error::{Result, fail};

/// The settings that `options` gives.
pub(crate) fn split_options(options: &str) -> Result<Vec<(String, String)>> {
    let words = words(options);
    let mut out = Vec::new();
    let mut words = words.into_iter();
    while let Some(w) = words.next() {
        let setting = if w == "-c" {
            words.next()
        } else if let Some(s) = w.strip_prefix("--").or_else(|| w.strip_prefix("-c")) {
            Some(s.to_string())
        } else {
            let e = format!("invalid command-line argument for server process: {w}");
            return Err(PgError::error(*b"42601", e).into());
        };
        let Some((name, value)) = setting.as_ref().and_then(|s| s.split_once('=')) else {
            let what = setting.unwrap_or_default();
            return fail(b"42601", format!("-c {what} requires a value"));
        };
        // `--search-path` names the setting too (`ParseLongOption`).
        out.push((name.replace('-', "_"), value.to_string()));
    }
    Ok(out)
}

/// Words between spaces; a backslash keeps the character after it.
fn words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c.is_ascii_whitespace() {
            out.extend(word.take());
            continue;
        }
        let c = if c == '\\' { chars.next() } else { Some(c) };
        word.get_or_insert_default().extend(c);
    }
    out.extend(word);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_settings() {
        let got = split_options(r"-c a=1  -cb=x\ y --search-path=p\\q").unwrap();
        let want = [("a", "1"), ("b", "x y"), ("search_path", r"p\q")];
        assert_eq!(got.len(), 3);
        assert!(got.iter().zip(want).all(|(g, w)| (&*g.0, &*g.1) == w));
        assert!(split_options("  ").unwrap().is_empty());
        assert!(split_options("-c").is_err() && split_options("-c a").is_err());
        assert!(split_options("-x").is_err());
    }
}
