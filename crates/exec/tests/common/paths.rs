//! Random texts that mostly are `jsonpath`s.

use pscale_exec::testgen::Rng;

/// What a path is made of, for texts that mostly are none.
const WORDS: &[&str] = &[
    "$",
    "@",
    "$.a",
    "$x",
    "last",
    ".a",
    ".b",
    ".\"c d\"",
    ".*",
    ".**",
    "{1 to 2}",
    "[*]",
    "[0]",
    "[1, 2 to last]",
    "[",
    "]",
    "(",
    ")",
    "(",
    ")",
    "? (@ > 1)",
    "?",
    "== ",
    "!= ",
    "< ",
    ">= ",
    "<>",
    " && ",
    " || ",
    "!",
    "+",
    "-",
    "*",
    "/",
    "%",
    ", ",
    " ",
    " ",
    " to ",
    "1",
    "2.50",
    "0x1f",
    "1e2",
    ".5",
    "\"s\"",
    "\"\\u0041\"",
    "true",
    "null",
    " is unknown",
    " starts with \"a\"",
    " like_regex \"^a\"",
    " flag \"i\"",
    "exists(",
    "exists ($)",
    ".type()",
    ".size()",
    ".decimal(1,2)",
    ".datetime(",
    ".time(3)",
    "strict ",
    "lax ",
    "/* c */",
    "\\",
    "_",
    "é",
    "{",
    "}",
    "&",
    ".",
    "=",
    "\n",
    "\t",
];

fn pick<'a>(rng: &mut Rng, of: &[&'a str]) -> &'a str {
    of[rng.below(of.len() as u64) as usize]
}

/// An expression that is mostly right.
fn expr(rng: &mut Rng, deep: u32) -> String {
    let many = if deep == 0 { 3 } else { 9 };
    let mut e = match rng.below(many) {
        0 => pick(rng, &["$", "$", "@", "last", "$x", "$\"y z\""]).into(),
        1 => pick(rng, &["1", "2.50", "0", "1e3", "0b11", "10_0", ".5", "7."]).into(),
        2 => pick(rng, &["\"a\"", "null", "true", "false", "\"\\t\\u00e9\""]).into(),
        3 | 4 => {
            let sign = pick(rng, &["+", "-", "*", "/", "%", " + ", " - ", " * "]);
            format!("{}{sign}{}", expr(rng, deep - 1), expr(rng, deep - 1))
        }
        5 => format!("{}{}", pick(rng, &["-", "+"]), expr(rng, deep - 1)),
        6 => format!("({})", predicate(rng, deep - 1)),
        _ => format!("({})", expr(rng, deep - 1)),
    };
    for _ in 0..rng.below(3) {
        e.push_str(&match rng.below(if deep == 0 { 3 } else { 6 }) {
            0 => pick(rng, &[".a", ".\"b c\"", ".*", "[*]", ".to", " .d "]).into(),
            1 => pick(rng, &[".**", ".**{1}", ".**{2 to last}", ".**{last}"]).to_owned(),
            2 => pick(
                rng,
                &[
                    ".type()",
                    ".size()",
                    ".keyvalue()",
                    ".decimal(3,-1)",
                    ".datetime(\"YY\")",
                    ".time_tz(2)",
                ],
            )
            .into(),
            3 => format!("[{}]", expr(rng, deep - 1)),
            4 => format!(
                "[{} to {}, {}]",
                expr(rng, deep - 1),
                expr(rng, deep - 1),
                expr(rng, deep - 1)
            ),
            _ => format!(" ? ({})", predicate(rng, deep - 1)),
        });
    }
    e
}

fn predicate(rng: &mut Rng, deep: u32) -> String {
    let inner = deep.saturating_sub(1);
    match rng.below(if deep == 0 { 3 } else { 9 }) {
        0 | 1 => {
            let sign = pick(rng, &["==", " != ", "<", " > ", "<=", ">=", "<>"]);
            format!("{}{sign}{}", expr(rng, inner), expr(rng, inner))
        }
        2 => {
            let what = [
                " starts with \"a\"",
                " starts with $x",
                " like_regex \"a.b\"",
                " like_regex \"A\" flag \"im\"",
            ];
            format!("{}{}", expr(rng, inner), pick(rng, &what))
        }
        3 | 4 => {
            let sign = pick(rng, &["&&", " || ", " && "]);
            format!("{}{sign}{}", predicate(rng, inner), predicate(rng, inner))
        }
        5 => format!("!({})", predicate(rng, inner)),
        6 => format!("exists ({})", expr(rng, inner)),
        7 => format!("({}) is unknown", predicate(rng, inner)),
        _ => format!("({})", predicate(rng, inner)),
    }
}

/// A `jsonpath`, or a text that is nearly one.
pub fn random(rng: &mut Rng) -> String {
    match rng.below(5) {
        0 => (0..=rng.below(7)).map(|_| pick(rng, WORDS)).collect(),
        1 => {
            let mut text: Vec<char> = expr(rng, 2).chars().collect();
            let at = rng.below(text.len() as u64) as usize;
            match rng.below(3) {
                0 => drop(text.remove(at)),
                1 => text.insert(at, text[at]),
                _ => text.insert(at, pick(rng, WORDS).chars().next().unwrap_or('a')),
            }
            text.into_iter().collect()
        }
        2 => format!(
            "{}{}",
            pick(rng, &["", "strict ", "lax "]),
            predicate(rng, 3)
        ),
        _ => format!("{}{}", pick(rng, &["", "strict ", "lax "]), expr(rng, 3)),
    }
}
