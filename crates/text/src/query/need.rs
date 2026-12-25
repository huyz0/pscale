//! Which lexemes a vector must have for a query to find it: what an index over the lexemes is asked for.

use std::cell::Cell;

use super::{Item, Operator, Query, Word};

/// The longest query of which this is told: an index would do more for a longer one than it saves.
const MAX_ITEMS: usize = 500;
/// How many choices (`|`) may lie in one another; what is deeper is left out.
const MAX_DEPTH: usize = 20;

/// What a vector has to have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Need<'a> {
    /// This lexeme.
    Word(&'a [u8]),
    /// One that begins so.
    Prefix(&'a [u8]),
    /// Each of the first, of which there is one at least, and none of the others.
    All(Vec<Need<'a>>, Vec<Need<'a>>),
    /// One of them.
    Any(Vec<Need<'a>>),
}

/// What a vector has to have so that `query` finds it, and whether that is enough: where weights and places
/// count it is not. None if the query may find a vector with none of its words, or is long.
pub fn need(query: Query<'_>) -> Option<(Need<'_>, bool)> {
    if query.is_empty() {
        return Some((Need::Any(Vec::new()), true));
    }
    if query.len() > MAX_ITEMS {
        return None;
    }
    let enough = Cell::new(true);
    let of = Of {
        query,
        depth: 0,
        enough: &enough,
    };
    let need = of.need(0, false)?;
    Some((need, enough.get()))
}

/// The items of a query, of which a need `depth` deep in the answer is told.
#[derive(Clone, Copy)]
struct Of<'a, 'e> {
    query: Query<'a>,
    depth: usize,
    /// Whether nothing was left out that also decides.
    enough: &'e Cell<bool>,
}

impl<'a> Of<'a, '_> {
    fn deeper(self) -> Option<Self> {
        let depth = self.depth + 1;
        (depth <= MAX_DEPTH).then_some(Of { depth, ..self })
    }

    fn leaves_out(self) {
        self.enough.set(false);
    }

    /// What item `at` needs; none for what may be met without any word, and where nothing is known. In a
    /// `phrase` a `!` is about places.
    fn need(self, at: usize, phrase: bool) -> Option<Need<'a>> {
        let (mut all, mut none) = (Vec::new(), Vec::new());
        self.deeper()?.sides(at, phrase, &mut all, &mut none);
        match (all.len(), none.len()) {
            (0, _) => None,
            (1, 0) => all.pop(),
            _ => Some(Need::All(all, none)),
        }
    }

    /// Puts what item `at` needs with others into `all` and `none`.
    fn sides(self, at: usize, phrase: bool, all: &mut Vec<Need<'a>>, none: &mut Vec<Need<'a>>) {
        let (operator, left) = match self.query.item(at) {
            Item::Word(word) => {
                if word.weights != 0 {
                    self.leaves_out();
                }
                return all.push(one(word));
            }
            Item::Operator { operator, left, .. } => (operator, at + left),
        };
        match operator {
            Operator::And | Operator::Phrase => {
                if operator == Operator::Phrase {
                    self.leaves_out();
                }
                let phrase = phrase || operator == Operator::Phrase;
                self.sides(left, phrase, all, none);
                self.sides(at + 1, phrase, all, none);
            }
            Operator::Not if phrase => {}
            Operator::Not => match self.enough(at + 1) {
                Some(enough) => none.push(enough),
                None => self.leaves_out(),
            },
            Operator::Or => {
                let mut any = Vec::new();
                if self.choices(at, phrase, &mut any).is_some() {
                    all.push(Need::Any(any));
                } else {
                    self.leaves_out();
                }
            }
        }
    }

    /// Puts what each choice of item `at` needs into `any`; none if one of them needs nothing.
    fn choices(self, at: usize, phrase: bool, any: &mut Vec<Need<'a>>) -> Option<()> {
        if let Item::Operator {
            operator: Operator::Or,
            left,
            ..
        } = self.query.item(at)
        {
            self.choices(at + left, phrase, any)?;
            return self.choices(at + 1, phrase, any);
        }
        any.push(self.need(at, phrase)?);
        Some(())
    }

    /// What is enough for item `at` to be found.
    fn enough(self, at: usize) -> Option<Need<'a>> {
        let (operator, left) = match self.query.item(at) {
            Item::Word(word) => return (word.weights == 0).then(|| one(word)),
            Item::Operator { operator, left, .. } => (operator, at + left),
        };
        let of = self.deeper()?;
        let (left, right) = match operator {
            Operator::And | Operator::Or => (of.enough(left), of.enough(at + 1)),
            Operator::Not | Operator::Phrase => return None,
        };
        match (left, right) {
            (Some(a), Some(b)) if operator == Operator::And => {
                Some(Need::All(vec![a, b], Vec::new()))
            }
            (Some(a), Some(b)) => Some(Need::Any(vec![a, b])),
            (one, other) if operator == Operator::Or => {
                self.leaves_out();
                one.or(other)
            }
            _ => None,
        }
    }
}

fn one(word: Word<'_>) -> Need<'_> {
    match word.prefix {
        true => Need::Prefix(word.lexeme),
        false => Need::Word(word.lexeme),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::Unwatched;
    use crate::query::read;
    use crate::search::finds;
    use crate::vector::{self, Vector};

    fn shown(need: &Need<'_>) -> String {
        let text = |b: &[u8]| String::from_utf8(b.to_vec()).unwrap();
        let list = |all: &[Need<'_>], with: &str| {
            let all: Vec<_> = all.iter().map(shown).collect();
            all.join(with)
        };
        match need {
            Need::Word(w) => text(w),
            Need::Prefix(w) => text(w) + "*",
            Need::All(all, none) if none.is_empty() => format!("({})", list(all, "&")),
            Need::All(all, none) => format!("({}-{})", list(all, "&"), list(none, "-")),
            Need::Any(any) => format!("({})", list(any, "|")),
        }
    }

    fn told(text: &str) -> Option<String> {
        let mut query = Vec::new();
        read(text, &mut query).unwrap();
        let (need, enough) = need(Query::new(&query))?;
        Some(shown(&need) + if enough { "" } else { " .." })
    }

    #[test]
    fn a_query_needs_the_words_that_nothing_goes_without() {
        for (query, want) in [
            ("", Some("()")),
            ("a", Some("a")),
            ("a:*", Some("a*")),
            ("a:B", Some("a ..")),
            ("a & b & c", Some("(a&b&c)")),
            ("a | b | c", Some("(a|b|c)")),
            ("a & (b | c)", Some("(a&(b|c))")),
            ("a <-> b <3> c", Some("(a&b&c) ..")),
            ("a & !b", Some("(a-b)")),
            ("a & !b:*", Some("(a-b*)")),
            // Only a place of that weight keeps a row out, and only that phrase.
            ("a & !b:A", Some("a ..")),
            ("a & !(b <-> c)", Some("a ..")),
            ("a & !(b & c)", Some("(a-(b&c))")),
            ("a & !(b & c:A)", Some("a ..")),
            ("a & !(b | c)", Some("(a-(b|c))")),
            ("a & !(b | c:A)", Some("(a-b) ..")),
            ("a & !!b", Some("a ..")),
            // `b` may be somewhere else.
            ("a <-> !b", Some("a ..")),
            ("a <-> (b & !c)", Some("(a&b) ..")),
            ("a <-> (b | c & !d)", Some("(a&(b|c)) ..")),
            ("(a & !b) | c", Some("((a-b)|c)")),
            ("!a", None),
            ("!a & !b", None),
            ("!a <-> !b", None),
            ("a | !b", None),
            ("c & (a | !b)", Some("c ..")),
        ] {
            assert_eq!(told(query).as_deref(), want, "{query}");
        }
    }

    #[test]
    fn of_long_and_deep_queries_less_is_told() {
        let words = |n: usize| vec!["a"; n].join("&");
        assert!(told(&words(250)).is_some() && told(&words(251)).is_none());
        assert!(told(&format!("!{}", words(250))).is_some());
        let deep = |n: usize| "(a|b&".repeat(n) + "c" + &")".repeat(n);
        let (nine, more) = (told(&deep(9)).unwrap(), told(&deep(40)).unwrap());
        assert!(nine.contains('c') && !more.contains('c'));
        assert!(more.matches('(').count() <= 2 * MAX_DEPTH);
    }

    /// Whether a vector with these lexemes has it.
    fn is_met(need: &Need<'_>, lexemes: &[&[u8]]) -> bool {
        let met = |n: &Need<'_>| is_met(n, lexemes);
        match need {
            Need::Word(word) => lexemes.contains(word),
            Need::Prefix(start) => lexemes.iter().any(|l| l.starts_with(start)),
            Need::All(all, none) => all.iter().all(met) && !none.iter().any(met),
            Need::Any(any) => any.iter().any(met),
        }
    }

    #[test]
    fn whatever_is_found_has_what_is_needed() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 16) % n
        };
        fn query(next: &mut impl FnMut(u64) -> u64, depth: u32) -> String {
            if depth == 0 || next(4) == 0 {
                let word = ["a", "ab", "b", "c"][next(4) as usize];
                return word.to_string() + ["", "", "", ":A", ":*", ":*B"][next(6) as usize];
            }
            let mut side = || query(next, depth - 1);
            let (a, b) = (side(), side());
            match next(5) {
                0 => format!("!({a})"),
                1 => format!("(({a}) | ({b}))"),
                2 => format!("(({a}) <-> ({b}))"),
                3 => format!("(({a}) <2> ({b}))"),
                _ => format!("(({a}) & ({b}))"),
            }
        }
        let (mut found, mut left_out, mut decided) = (0, 0, 0);
        for _ in 0..20_000 {
            let text = query(&mut next, 4);
            let mut q = Vec::new();
            read(&text, &mut q).unwrap();
            let words: Vec<String> = (0..next(5))
                .map(|_| {
                    let word = ["a", "ab", "b", "c", "d"][next(5) as usize];
                    match next(3) {
                        0 => word.into(),
                        _ => format!("{word}:{}{}", 1 + next(4), ["", "A", "B"][next(3) as usize]),
                    }
                })
                .collect();
            let mut v = Vec::new();
            vector::read(&words.join(" "), &mut v).unwrap();
            let (q, v) = (Query::new(&q), Vector::new(&v));
            let lexemes: Vec<_> = v.iter().map(|(lexeme, _)| lexeme).collect();
            let needed = need(q);
            let met = needed.as_ref().is_none_or(|(n, _)| is_met(n, &lexemes));
            let is_found = finds(v, q, Unwatched).unwrap_or_else(|e| match e {});
            assert!(met || !is_found, "{text} finds {words:?}");
            if needed.as_ref().is_some_and(|(_, enough)| *enough) {
                assert_eq!(met, is_found, "{text} and {words:?}");
                decided += u32::from(is_found);
            }
            // One that may find a row without its words says so.
            if lexemes.is_empty() && is_found {
                assert_eq!(needed, None, "{text}");
            }
            found += u32::from(is_found);
            left_out += u32::from(!met);
        }
        assert!(found > 4_000 && left_out > 4_000, "{found} {left_out}");
        assert!(decided > 1_000, "{decided}");
    }
}
