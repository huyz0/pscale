//! Normal forms of Unicode (`varlena.c`, `unicode_norm.c`), as Postgres 17
//! has them: of Unicode 15.1.

use std::sync::LazyLock;

use unicode_normalization::char::{canonical_combining_class, decompose_compatible};
use unicode_normalization::{UnicodeNormalization, is_nfc, is_nfd, is_nfkc, is_nfkd};

use super::kernel::{Arg, Bool, Out, Reader, Ret, Text, fixed};
use super::zoned::zoned;
use super::{Entry, Run, table};
use crate::error::{ExecError, Result, SqlState};
use crate::memory::{MemoryBudget, Reservation};

table! {
    4350 "normalize" (s: Text, form: Text) -> Text |out| = normalize(s, Form::named(form)?, out);
    4549 "unicode_version" () -> Text |out| = out.put(b"15.1");
    6105 "unicode_assigned" (s: Text) -> Bool = Ok(assigned(s).into());
}

// Its result does not depend on the session; it counts against its budget.
zoned! { CHECK;
    4351 "is_normalized" (s: Text, form: Text) -> Bool Strict false |env| = {
        let form = Form::named(form)?;
        let _held = room(s, env.budget)?;
        Ok(is_normalized(s, form).into())
    };
}

/// A text of fewer bytes takes less than 256 KiB, which is not counted.
const SHORT: usize = 8 << 10;

/// The memory that putting `s` in a form takes beside the result. The marks behind a letter are
/// kept until the last of them is there, to be put in order: 8 bytes each and 4 for those that
/// do not combine, in vectors that double, and are copied when they do.
fn room(s: &[u8], budget: Option<&MemoryBudget>) -> Result<Option<Reservation>> {
    let (Some(budget), false) = (budget, s.len() < SHORT || s.is_ascii()) else {
        return Ok(None);
    };
    let (mut run, mut longest) = (0usize, 0usize);
    for c in text(s).chars() {
        decompose_compatible(c, |c| {
            run = match canonical_combining_class(c) {
                0 => 0,
                _ => run + 1,
            };
            longest = longest.max(run);
        });
    }
    let mut held = budget.reservation();
    held.grow(longest * 3 * (8 + 4))?;
    Ok(Some(held))
}

fn text(s: &[u8]) -> &str {
    std::str::from_utf8(s).expect("text is UTF-8")
}

#[derive(Clone, Copy)]
enum Form {
    Nfc,
    Nfd,
    Nfkc,
    Nfkd,
}

impl Form {
    fn named(s: &[u8]) -> Result<Form> {
        let s = text(s);
        let all = [
            ("NFC", Form::Nfc),
            ("NFD", Form::Nfd),
            ("NFKC", Form::Nfkc),
            ("NFKD", Form::Nfkd),
        ];
        let mut all = all.into_iter();
        let found = all.find(|(name, _)| s.eq_ignore_ascii_case(name));
        found.map(|(_, form)| form).ok_or_else(|| {
            let message = format!("invalid normalization form: {s}");
            ExecError::new(SqlState::InvalidParameterValue, message)
        })
    }
}

/// The characters Unicode 15.1 has, as ranges in order: made from
/// `unicode_category_table.h`.
static ASSIGNED: LazyLock<Vec<(u32, u32)>> = LazyLock::new(|| {
    let hex = |s| u32::from_str_radix(s, 16).expect("a hexadecimal number");
    let lines = include_str!("unicode_15_1.txt").lines();
    lines
        .map(|l| l.split_once(' ').expect("two numbers"))
        .map(|(first, last)| (hex(first), hex(last)))
        .collect()
});

fn is_assigned(c: char) -> bool {
    let c = u32::from(c);
    c < 0x378 || {
        let at = ASSIGNED.partition_point(|r| r.1 < c);
        ASSIGNED.get(at).is_some_and(|r| r.0 <= c)
    }
}

fn assigned(s: &[u8]) -> bool {
    s.is_ascii() || text(s).chars().all(is_assigned)
}

/// The parts of `s` whose characters all are or all are not of 15.1. A later
/// version may take those of the second kind apart or put them together with
/// others, where Postgres leaves them and nothing moves across them.
fn parts(s: &str) -> impl Iterator<Item = (bool, &str)> {
    let mut rest = s;
    std::iter::from_fn(move || {
        let known = is_assigned(rest.chars().next()?);
        let end = rest.find(|c| is_assigned(c) != known);
        let (part, more) = rest.split_at(end.unwrap_or(rest.len()));
        rest = more;
        Some((known, part))
    })
}

fn normalize(s: &[u8], form: Form, out: &mut Out<'_>) -> Result<()> {
    if s.is_ascii() {
        return out.put(s);
    }
    let _held = room(s, out.budget())?;
    let mut put = |c: char| out.put(c.encode_utf8(&mut [0; 4]).as_bytes());
    for (known, part) in parts(text(s)) {
        match form {
            _ if !known => part.chars().try_for_each(&mut put)?,
            Form::Nfc => part.nfc().try_for_each(&mut put)?,
            Form::Nfd => part.nfd().try_for_each(&mut put)?,
            Form::Nfkc => part.nfkc().try_for_each(&mut put)?,
            Form::Nfkd => part.nfkd().try_for_each(&mut put)?,
        }
    }
    Ok(())
}

fn is_normalized(s: &[u8], form: Form) -> bool {
    let is = match form {
        Form::Nfc => is_nfc,
        Form::Nfd => is_nfd,
        Form::Nfkc => is_nfkc,
        Form::Nfkd => is_nfkd,
    };
    s.is_ascii() || parts(text(s)).all(|(known, part)| !known || is(part))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expr::Expr;
    use crate::scalar::eval::{Env, eval_row};
    use crate::testgen::call;
    use crate::types::{Datum, TypeKind};

    fn text_of(name: &str, args: Vec<Expr>) -> Datum {
        let e = call(name, &vec![TypeKind::Text; args.len()], args);
        eval_row(&e, &[], &Env::default()).unwrap()
    }

    fn md5(s: String) -> String {
        let s = Expr::lit(Datum::Text(s.into()));
        match text_of("md5", vec![s]) {
            Datum::Text(d) => d.to_string(),
            d => panic!("{d:?}"),
        }
    }

    /// Marks that wait to be put in order are reserved, those that a character
    /// without a class is taken apart into (U+0F73) too.
    #[test]
    fn a_run_of_marks_counts_against_the_budget() {
        for (mark, each) in [("\u{301}", 1), ("\u{f73}", 2)] {
            let n = 100_000;
            let s = format!("e{}", mark.repeat(n));
            let (short, plain) = ("\u{301}".repeat(1000), "é".repeat(n));
            let need = (n + usize::from(each == 2) * n) * 36;
            assert_eq!(room(s.as_bytes(), None).unwrap().map(|_| ()), None);
            let budget = MemoryBudget::new(need);
            let held = room(s.as_bytes(), Some(&budget)).unwrap();
            assert_eq!(budget.used(), need);
            drop(held);
            assert!(room(short.as_bytes(), Some(&budget)).unwrap().is_none());
            let held = room(plain.as_bytes(), Some(&budget)).unwrap();
            assert_eq!(budget.used(), 36);
            drop(held);
            let less = MemoryBudget::new(need - 1);
            assert!(room(s.as_bytes(), Some(&less)).is_err());
            for (name, budget, fits) in [
                // The arguments are kept, and count, meanwhile.
                ("is_normalized", need + s.len() + 64, true),
                ("is_normalized", need - 1, false),
                ("normalize", need - 1, false),
            ] {
                let budget = MemoryBudget::new(budget);
                let env = Env {
                    budget: Some(&budget),
                    ..Env::default()
                };
                let args = [s.as_str(), "NFC"].map(|s| Expr::lit(Datum::Text(s.into())));
                let got = eval_row(&call(name, &[TypeKind::Text; 2], args.into()), &[], &env);
                match fits {
                    true => assert_eq!(got.unwrap(), Datum::Bool(false)),
                    false => assert_eq!(got.unwrap_err().state, SqlState::OutOfMemory),
                }
                assert_eq!(budget.used(), 0);
            }
        }
    }

    /// Every character with two marks behind it, and twice before a letter,
    /// in each form: the hashes are of Postgres 17.12's answers to the same.
    #[test]
    fn every_character_takes_the_forms_it_has_in_postgres() {
        let every = || (1..=0x10FFFF).filter_map(char::from_u32);
        let marks: String = every()
            .flat_map(|c| [' ', c, '\u{301}', '\u{323}'])
            .collect();
        let twice: String = every().flat_map(|c| [c, c, 'e']).collect();
        let hashes = [
            (
                "NFC",
                "4a97525b003cce4a5a4928bb3816cbd4",
                "24c52989db1bede325081f2644f9ce9c",
            ),
            (
                "NFD",
                "2d45acecb5cb48716e0bdb58e9cca195",
                "bf315264b2f38e523ffbb66a1a710664",
            ),
            (
                "NFKC",
                "b12e8dbd470d305547ec4082275e9382",
                "f12cad7408608ab65b2ce98105a98e8c",
            ),
            (
                "NFKD",
                "4547c76e62aa2097f4432f91eb67897c",
                "2d00570d703504b6ca6dfcb8edcb0705",
            ),
        ];
        for (form, first, second) in hashes {
            for (s, hash) in [(&marks, first), (&twice, second)] {
                let args = [s.as_str(), form].map(|s| Expr::lit(Datum::Text(s.into())));
                let Datum::Text(n) = text_of("normalize", args.to_vec()) else {
                    panic!("a text")
                };
                assert_eq!(md5(n.to_string()), hash, "{form}");
            }
        }
        let bits = every().map(|c| {
            let s = c.to_string();
            let forms = [Form::Nfc, Form::Nfd, Form::Nfkc]
                .into_iter()
                .zip([2, 4, 8]);
            let is = forms.map(|(f, bit)| bit * u8::from(is_normalized(s.as_bytes(), f)));
            (u8::from(assigned(s.as_bytes())) + is.sum::<u8>()).to_string()
        });
        assert_eq!(md5(bits.collect()), "759b3c1c44b1f86c689238bf4c6636a1");
    }
}
