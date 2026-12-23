//! Templates of numbers (`NUM_keywords`, `NUMDesc`).

use super::{Case, Keyword, Marks, Part, itself, parse};
use crate::error::{ExecError, Result, SqlState};

/// What a keyword stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NumberKey {
    Comma,
    Point,
    Zero,
    Nine,
    Blank,
    /// `C`, which no one implements.
    Currency,
    LocalePoint,
    Exponent,
    Fill,
    Group,
    Symbol,
    Minus,
    Plus,
    Brackets,
    Roman,
    PlusMinus,
    Sign,
    /// `SP`, which no one implements.
    Spelled,
    Ordinal,
    Shift,
}

const fn word(name: &'static str, key: NumberKey) -> Keyword<NumberKey> {
    Keyword { name, key }
}

static KEYWORDS: [Keyword<NumberKey>; 20] = {
    use NumberKey::*;
    [
        word(",", Comma),
        word(".", Point),
        word("0", Zero),
        word("9", Nine),
        word("B", Blank),
        word("C", Currency),
        word("D", LocalePoint),
        word("EEEE", Exponent),
        word("FM", Fill),
        word("G", Group),
        word("L", Symbol),
        word("MI", Minus),
        word("PL", Plus),
        word("PR", Brackets),
        word("RN", Roman),
        word("SG", PlusMinus),
        word("SP", Spelled),
        word("S", Sign),
        word("TH", Ordinal),
        word("V", Shift),
    ]
};

/// Where `S` puts the sign.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Anchor {
    #[default]
    None,
    Before,
    After,
}

/// `NUMDesc`: what the parts of a template say together.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Shape {
    pub(super) point: bool,
    pub(super) zero: bool,
    pub(super) blank: bool,
    pub(super) fill: bool,
    pub(super) sign: bool,
    pub(super) brackets: bool,
    pub(super) minus: bool,
    pub(super) plus: bool,
    pub(super) roman: bool,
    pub(super) shift: bool,
    pub(super) exponent: bool,
    pub(super) anchor: Anchor,
    /// Digits before the point.
    pub(super) before: i32,
    /// Digits after it.
    pub(super) after: i32,
    /// Digits after `V`.
    pub(super) shifted: i32,
    /// Digits before `S`.
    pub(super) before_sign: i32,
    /// The first digit that is a `0`, from 1, and the last.
    pub(super) zero_from: i32,
    pub(super) zero_to: i32,
}

#[cold]
fn refused(message: &'static str) -> ExecError {
    ExecError::new(SqlState::SyntaxError, message)
}

impl Shape {
    /// `NUMDesc_prepare`: one more keyword.
    fn add(&mut self, key: NumberKey) -> Result<()> {
        use NumberKey::*;
        if self.exponent && key != Exponent {
            return Err(refused("\"EEEE\" must be the last pattern used"));
        }
        match key {
            Nine | Zero if self.brackets => {
                return Err(refused(match key {
                    Nine => "\"9\" must be ahead of \"PR\"",
                    _ => "\"0\" must be ahead of \"PR\"",
                }));
            }
            Nine if self.shift => self.shifted += 1,
            Nine if self.point => self.after += 1,
            Nine => self.before += 1,
            Zero => {
                if !self.zero && !self.point {
                    self.zero = true;
                    self.zero_from = self.before + 1;
                }
                match self.point {
                    true => self.after += 1,
                    false => self.before += 1,
                }
                self.zero_to = self.before + self.after;
            }
            Blank => self.blank |= self.before == 0 && self.after == 0 && !self.zero,
            Point | LocalePoint => {
                if self.point {
                    return Err(refused("multiple decimal points"));
                }
                if self.shift {
                    return Err(refused("cannot use \"V\" and decimal point together"));
                }
                self.point = true;
            }
            Fill => self.fill = true,
            Sign => self.anchor_sign()?,
            Minus | Plus | PlusMinus => {
                if self.sign {
                    return Err(refused(match key {
                        Minus => "cannot use \"S\" and \"MI\" together",
                        Plus => "cannot use \"S\" and \"PL\" together",
                        _ => "cannot use \"S\" and \"SG\" together",
                    }));
                }
                self.minus |= key != Plus;
                self.plus |= key != Minus;
            }
            Brackets => {
                if self.sign || self.plus || self.minus {
                    return Err(refused(
                        "cannot use \"PR\" and \"S\"/\"PL\"/\"MI\"/\"SG\" together",
                    ));
                }
                self.brackets = true;
            }
            Roman => self.roman = true,
            Shift => {
                if self.point {
                    return Err(refused("cannot use \"V\" and decimal point together"));
                }
                self.shift = true;
            }
            Exponent => {
                if self.exponent {
                    return Err(refused("cannot use \"EEEE\" twice"));
                }
                if self.blank
                    || self.fill
                    || self.sign
                    || self.brackets
                    || self.minus
                    || self.plus
                    || self.roman
                    || self.shift
                {
                    return Err(refused("\"EEEE\" is incompatible with other formats").with_detail(
                        "\"EEEE\" may only be used together with digit and decimal point patterns.",
                    ));
                }
                self.exponent = true;
            }
            Comma | Currency | Group | Symbol | Spelled | Ordinal => {}
        }
        Ok(())
    }

    fn anchor_sign(&mut self) -> Result<()> {
        if self.sign {
            return Err(refused("cannot use \"S\" twice"));
        }
        if self.plus || self.minus || self.brackets {
            return Err(refused(
                "cannot use \"S\" and \"PL\"/\"MI\"/\"SG\"/\"PR\" together",
            ));
        }
        self.sign = true;
        if self.point {
            self.anchor = Anchor::After;
        } else {
            self.anchor = Anchor::Before;
            self.before_sign = self.before;
        }
        Ok(())
    }
}

/// A part of a template of numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Piece {
    /// A keyword, and whether it is in lower case.
    Key(NumberKey, bool),
    Text(char),
}

/// A template of numbers.
#[derive(Debug)]
pub(crate) struct NumberTemplate {
    pub(super) pieces: Vec<Piece>,
    pub(super) shape: Shape,
}

impl NumberTemplate {
    /// The most bytes of parts for a byte of text.
    pub(crate) const SIZE: usize = size_of::<Piece>();

    pub(crate) fn read(text: &str) -> Result<NumberTemplate> {
        let mut shape = Shape::default();
        let mut pieces = Vec::with_capacity(text.len());
        let Ok(parts) = parse(text, &KEYWORDS, false, |s| itself(s, false));
        for part in parts {
            pieces.push(match part {
                Part::Key(k, Marks { case, .. }) => {
                    shape.add(k.key)?;
                    Piece::Key(k.key, case == Case::Lower)
                }
                Part::Text(c) | Part::Separator(c) | Part::Space(c) => Piece::Text(c),
            });
        }
        Ok(NumberTemplate { pieces, shape })
    }

    /// The most bytes a number takes by it (`NUM_MAX_ITEM_SIZ`); more only
    /// where a Roman number has 15 letters.
    pub(crate) fn widest(&self) -> usize {
        self.pieces.len() * 16
    }
}
