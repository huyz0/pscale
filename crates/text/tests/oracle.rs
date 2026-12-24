//! What Postgres 17 makes of the same texts, recorded by
//! `scripts/text-oracle.py`. `PSCALE_TEXT_CASES` names a directory with files
//! of the same names and more cases.

mod common;

use common::compare;
use pscale_text::dictionary::{Configuration, Dictionary, Read, Room};
use pscale_text::parser::{Parser, Unwatched};
use pscale_text::stem::Language;
use std::collections::BTreeMap;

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
