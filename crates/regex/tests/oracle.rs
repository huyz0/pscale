//! The crate matches what Postgres 17 does: its own tests of its regular
//! expressions, and patterns made at random. `scripts/regex-oracle.py`
//! recorded both, and says what a line is.

use pscale_regex::{Error, Flags, Regex, Span};

/// Undoes the escapes of `COPY`.
fn unescape(field: &str) -> String {
    let mut chars = field.chars();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next().expect("an escape") {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                'b' => '\x08',
                'f' => '\x0C',
                'v' => '\x0B',
                c => c,
            },
            c => c,
        });
    }
    out
}

/// The flags of `parse_test_flags`; whether all matches are asked for.
fn flags(options: &str) -> (Flags, bool) {
    let (mut flags, mut all) = (Flags::ADVANCED, false);
    for c in options.chars() {
        match c {
            'g' => all = true,
            'i' => flags.set(Flags::ICASE),
            'n' => flags.set(Flags::NEWLINE),
            'p' => {
                flags.set(Flags::NLSTOP);
                flags.clear(Flags::NLANCH);
            }
            'w' => {
                flags.clear(Flags::NLSTOP);
                flags.set(Flags::NLANCH);
            }
            'x' => flags.set(Flags::EXPANDED),
            'a' => flags.set(Flags::ADVF),
            'b' => flags.clear(Flags::ADVANCED),
            'e' => {
                flags.clear(Flags::ADVANCED);
                flags.set(Flags::EXTENDED);
            }
            'q' => {
                flags.clear(Flags::ADVANCED);
                flags.set(Flags::QUOTE);
            }
            'o' => flags.set(Flags::NOSUB),
            // What Postgres should say of the pattern, or how it is run.
            'A'..='Z' | '-' | '*' | '%' | '0' => {}
            c => panic!("option {c}"),
        }
    }
    (flags, all)
}

/// What `test_regex` returns: where the matches and their groups are,
/// each by its first and last character.
fn matches(pattern: &str, text: &str, options: &str) -> Result<String, Error> {
    let (flags, all) = flags(options);
    let mut regex = Regex::new(pattern, flags, &|| false)?;
    let mut spans = vec![None; regex.groups() + 1];
    let mut search = regex.search(text, &|| false);
    let context = || format!("{pattern:?} on {text:?}");
    let chars = |at: usize| {
        text.get(..at)
            .unwrap_or_else(|| panic!("{}", context()))
            .chars()
            .count() as i64
    };
    let (mut from, mut found) = (0, Vec::new());
    while search.find(from, &mut spans)? {
        let at = |s: &Option<Span>| match s {
            Some(s) => format!("{} {}", chars(s.start), chars(s.end) - 1),
            None => "-1 -1".into(),
        };
        found.push(spans.iter().map(at).collect::<Vec<_>>().join(","));
        let whole = spans[0].expect("the match");
        from = whole.end;
        if whole.start == whole.end {
            from += text[from..].chars().next().map_or(1, char::len_utf8);
        }
        if !all || from > text.len() {
            break;
        }
    }
    assert_eq!(
        search.is_match()?,
        search.find(0, &mut [None])?,
        "{pattern}"
    );
    Ok(found.join(";"))
}

fn check(name: &str, recorded: &str) {
    let mut wrong = Vec::new();
    for line in recorded.lines() {
        let fields: Vec<String> = line.split('\t').map(unescape).collect();
        let [options, pattern, text, theirs] = &fields[..] else {
            panic!("{line}");
        };
        let ours = matches(pattern, text, options);
        let ours = ours.unwrap_or_else(|e| format!("invalid regular expression: {e}"));
        if ours != *theirs {
            wrong.push(format!(
                "{pattern:?} on {text:?} with {options:?}:\n  ours   {ours}\n  theirs {theirs}"
            ));
        }
    }
    let shown = wrong
        .iter()
        .take(20)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    assert!(wrong.is_empty(), "{name}: {} differ\n{shown}", wrong.len());
}

#[test]
fn postgres_own_tests_match_the_same() {
    check("ported", include_str!("../tests/oracle/ported.tsv"));
}

#[test]
fn what_is_no_pattern_is_refused_the_same() {
    check("syntax", include_str!("../tests/oracle/syntax.tsv"));
}

#[test]
fn what_random_patterns_do_not_reach_matches_the_same() {
    check("chosen", include_str!("../tests/oracle/chosen.tsv"));
}

#[test]
fn random_patterns_match_the_same() {
    match std::env::var("PSCALE_REGEX_CASES") {
        Ok(path) => check(&path, &std::fs::read_to_string(&path).expect("cases")),
        Err(_) => check("random", include_str!("../tests/oracle/random.tsv")),
    }
}
