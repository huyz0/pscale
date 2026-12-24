//! The startup message's `options`: `-c name=value` and `--name=value`, as a server's command
//! line would have them (`pg_split_opts`, `process_postgres_switches`).

use pscale_wire::PgError;
use pscale_wire::startup::Startup;

use crate::error::{Result, fail};
use crate::guc::boolean;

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

/// Whether a client asked with `pscale.direct`, as a parameter or among its options, to be served by
/// the node that it is connected to or by none.
pub fn wants_direct(startup: &Startup) -> bool {
    let mut wants = false;
    let mut note = |name: &str, value: &str| {
        if name.eq_ignore_ascii_case("pscale.direct") {
            wants = boolean(value) == Some(true);
        }
    };
    for (name, value) in &startup.params {
        if name == "options" {
            // Those that are wrong are refused when the session begins.
            let all = split_options(value).unwrap_or_default();
            all.iter().for_each(|(name, value)| note(name, value));
        } else {
            note(name, value);
        }
    }
    wants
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

    #[test]
    fn a_client_asks_to_be_served_here_or_nowhere() {
        let wants = |params: &[(&str, &str)]| {
            let params = params.iter().map(|(n, v)| (n.to_string(), v.to_string()));
            wants_direct(&Startup {
                params: params.collect(),
                ..Startup::default()
            })
        };
        assert!(!wants(&[]) && !wants(&[("search_path", "on")]));
        assert!(wants(&[("pscale.direct", "on")]) && wants(&[("PSCALE.Direct", "1")]));
        assert!(wants(&[("options", "-c a=1 --pscale.direct=true")]));
        assert!(!wants(&[("options", "-c pscale.direct=off")]));
        // The last one counts, as for any setting; what is wrong is not for this to say.
        assert!(!wants(&[(
            "options",
            "-c pscale.direct=on -c pscale.direct=no"
        )]));
        assert!(!wants(&[("options", "-c pscale.direct=on -x")]));
        assert!(!wants(&[("pscale.direct", "maybe")]));
    }
}
