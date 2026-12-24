//! What Postgres 17 makes of the same texts, recorded by
//! `scripts/text-oracle.py`. `PSCALE_TEXT_CASES` names a directory with files
//! of the same names and more cases.

use pscale_text::dictionary::{Configuration, Dictionary, Read, Room};
use pscale_text::parser::{Parser, Unwatched};
use pscale_text::stem::Language;
use std::collections::BTreeMap;

/// Compares each case's last column with what `ours` gives for the others.
fn compare(name: &str, recorded: &str, ours: impl Fn(&[String]) -> Option<String>) {
    let longer = std::env::var("PSCALE_TEXT_CASES")
        .map(|dir| std::fs::read_to_string(format!("{dir}/{name}.tsv")).unwrap_or_default());
    let mut wrong = Vec::new();
    let mut cases = 0;
    for line in recorded
        .lines()
        .chain(longer.iter().flat_map(|l| l.lines()))
    {
        let mut case: Vec<_> = line.split('\t').map(text).collect();
        let wanted = case.pop().unwrap();
        if let Some(ours) = ours(&case) {
            cases += 1;
            if ours != wanted {
                wrong.push(format!("{case:?}\n  ours   {ours}\n  wanted {wanted}\n"));
            }
        }
    }
    assert!(cases > 500);
    let shown = wrong[..wrong.len().min(10)].concat();
    assert!(
        wrong.is_empty(),
        "{} of {cases} differ:\n{shown}",
        wrong.len()
    );
}

/// A column as COPY wrote it.
fn text(column: &str) -> String {
    let mut out = String::new();
    let mut rest = column.chars();
    while let Some(c) = rest.next() {
        out.push(match c {
            '\\' => match rest.next().unwrap() {
                't' => '\t',
                'n' => '\n',
                'r' => '\r',
                'b' => '\x08',
                'f' => '\x0c',
                'v' => '\x0b',
                '\\' => '\\',
                other => panic!("\\{other}"),
            },
            c => c,
        });
    }
    out
}

#[test]
fn tokens() {
    compare("tokens", include_str!("oracle/tokens.tsv"), |case| {
        let tokens = Parser::new(&case[0]);
        let tokens: Vec<_> = tokens
            .map(|Ok(t)| format!("{} {}", t.kind as u8, t.text.len()))
            .collect();
        Some(tokens.join(","))
    });
}

/// Recorded without stop words.
fn stem(case: &[String]) -> Option<String> {
    let languages: BTreeMap<_, _> = Language::ALL.map(|l| (l.name(), l)).into();
    let dictionary = Dictionary::Stem(languages[&*case[0]]);
    dictionary
        .lexeme(&case[1], &mut Vec::new())
        .map(str::to_owned)
}

#[test]
fn stems() {
    compare("stems", include_str!("oracle/stems.tsv"), stem);
}

#[test]
fn stems_by_every_branch() {
    compare("chosen", include_str!("oracle/chosen.tsv"), stem);
}

#[test]
fn lexemes() {
    compare("lexemes", include_str!("oracle/lexemes.tsv"), |case| {
        let mut at = 0;
        let mut found = BTreeMap::<String, Vec<usize>>::new();
        let configuration = Configuration::named(&case[0]).unwrap();
        let mut room = Room::default();
        let mut reader = configuration.read(&case[1], &mut room, Unwatched);
        while let Ok(Some((_, read))) = reader.read() {
            at += usize::from(read != Read::TooLong);
            if let Read::Lexeme(lexeme) = read {
                found.entry(lexeme.to_owned()).or_default().push(at);
            }
        }
        let mut found: Vec<_> = found.into_iter().collect();
        found.sort_by(|a, b| (a.1[0], &a.0).cmp(&(b.1[0], &b.0)));
        let shown = found.iter().map(|(lexeme, at)| {
            let at: Vec<_> = at.iter().map(usize::to_string).collect();
            format!("{lexeme}:{}", at.join(","))
        });
        Some(shown.collect::<Vec<_>>().join(" "))
    });
}
