//! What shows how texts are searched, a row at a time from the text crate's own values.

use super::{Eval, Result};
use pscale_exec::scalar::search::{Configuration, Dictionary, config_oid};
use pscale_exec::sets::Search;
use pscale_exec::types::array::{Dim, build};
use pscale_exec::types::{Datum, TypeKind};
use pscale_text::parser::{Kind, Parser};
use pscale_text::vector::Vector;

fn text(s: &str) -> Datum {
    Datum::Text(s.into())
}

fn array(element: TypeKind, items: Vec<Datum>) -> Datum {
    let len = items.len() as i32;
    let dims = (len > 0).then_some(Dim { len, lower: 1 });
    let each = |i: usize| Ok::<_, pscale_exec::ExecError>(items[i].clone());
    Datum::Array(build(element, dims.as_slice(), each).expect("it is small"))
}

/// A token by its kind, and what the configuration `by` makes of it.
fn debug(by: Configuration, kind: Kind, token: &str) -> Vec<Datum> {
    let dictionary = by.dictionary(kind);
    let number = dictionary.map(|d| {
        let oid = match d {
            Dictionary::Simple => 3765,
            Dictionary::Stem(language) => config_oid(Configuration::Of(language)) - 1,
        };
        Datum::Word(TypeKind::Regdictionary, oid.into())
    });
    let mut room = Vec::new();
    let lexemes = dictionary.map(|d| {
        let lexeme = d.lexeme(token, &mut room);
        array(TypeKind::Text, lexeme.into_iter().map(text).collect())
    });
    vec![
        text(kind.alias()),
        text(kind.description()),
        text(token),
        array(TypeKind::Regdictionary, number.iter().cloned().collect()),
        number.unwrap_or(Datum::Null),
        lexemes.unwrap_or(Datum::Null),
    ]
}

/// A lexeme of a vector, where it stands and how it weighs.
fn lexeme(vector: Vector<'_>, i: usize) -> Vec<Datum> {
    let places: Vec<_> = vector.places(i).iter().collect();
    let of = |element, items: Vec<Datum>| match items.is_empty() {
        true => Datum::Null,
        false => array(element, items),
    };
    let at = places.iter().map(|p| Datum::Int2(p.at() as i16));
    let weights = places
        .iter()
        .map(|p| text(&char::from(p.weight().letter()).to_string()));
    vec![
        text(std::str::from_utf8(vector.lexeme(i)).expect("whole characters")),
        of(TypeKind::Int2, at.collect()),
        of(TypeKind::Text, weights.collect()),
    ]
}

impl Eval<'_, '_> {
    /// The parser's number or name is left to the recorded answers.
    pub(super) fn search(&self, of: Search, args: &[Datum]) -> Result<Vec<Vec<Datum>>> {
        let last = args.last().and_then(Datum::bytes).unwrap_or_default();
        let read = || {
            Parser::new(std::str::from_utf8(last).expect("a text")).map(|t| t.expect("it goes on"))
        };
        Ok(match of {
            Search::Kinds => Kind::all()
                .map(|k| {
                    vec![
                        Datum::Int4(k as i32),
                        text(k.alias()),
                        text(k.description()),
                    ]
                })
                .collect(),
            Search::Tokens => read()
                .map(|t| vec![Datum::Int4(t.kind as i32), text(t.text)])
                .collect(),
            Search::Debug => {
                let by = match args {
                    [Datum::Word(_, oid), _] => {
                        Configuration::all().find(|c| i64::from(config_oid(*c)) == *oid)
                    }
                    _ => Some(self.env.style.search),
                };
                let rows = by.map(|by| read().map(move |t| debug(by, t.kind, t.text)));
                rows.into_iter().flatten().collect()
            }
            Search::Lexemes => {
                let vector = Vector::new(last);
                (0..vector.len()).map(|i| lexeme(vector, i)).collect()
            }
        })
    }
}
