//! The set of characters between brackets.

use super::{Parse, Parser};
use crate::chars::{Named, Set, element, other_case};
use crate::lex::Token;
use crate::{Error, Flags};

impl Parser<'_> {
    /// The set in brackets; its end is next.
    pub(super) fn brackets(&mut self, negated: bool) -> Parse<Set> {
        self.lex.advance()?;
        let mut ranges = Vec::new();
        while !self.sees(Token::EndBracket) {
            self.bracket_part(&mut ranges)?;
        }
        let set = Set::new(ranges);
        if !negated {
            return Ok(set);
        }
        if self.lex.flags.has(Flags::NLSTOP) {
            let mut ranges = set.ranges().to_vec();
            ranges.push(('\n'.into(), '\n'.into()));
            return Ok(Set::new(ranges).complement());
        }
        Ok(set.complement())
    }

    fn bracket_part(&mut self, ranges: &mut Vec<(u32, u32)>) -> Parse<()> {
        let icase = self.lex.flags.has(Flags::ICASE);
        let from = match self.lex.next {
            Token::Plain(c) => {
                self.lex.advance()?;
                c
            }
            Token::Element => self.element()?,
            Token::Equivalents => {
                // No two characters are.
                let c = self.element()?;
                add_range(ranges, c, c, icase);
                return Ok(());
            }
            Token::Class => {
                let class = Named::of(self.lex.name()?).ok_or(Error::Class)?;
                ranges.extend(class.ranges(icase));
                return Ok(());
            }
            Token::In(class) => {
                ranges.extend(class.ranges(icase));
                return self.lex.advance();
            }
            Token::NotIn(class) => {
                let set = Set::new(class.ranges(icase).to_vec());
                ranges.extend(set.complement().ranges());
                return self.lex.advance();
            }
            _ => return Err(Error::Range),
        };
        let mut to = from;
        if self.eat(Token::Range)? {
            to = match self.lex.next {
                Token::Element => self.element()?,
                Token::Plain(c) => {
                    self.lex.advance()?;
                    c
                }
                Token::Range => {
                    self.lex.advance()?;
                    '-'.into()
                }
                _ => return Err(Error::Range),
            };
        }
        if from > to {
            return Err(Error::Range);
        }
        add_range(ranges, from, to, icase);
        Ok(())
    }

    fn element(&mut self) -> Parse<u32> {
        element(self.lex.name()?).ok_or(Error::Collating)
    }
}

/// Adds the characters from one to another, and with `icase` their other
/// cases.
fn add_range(ranges: &mut Vec<(u32, u32)>, from: u32, to: u32, icase: bool) {
    ranges.push((from, to));
    if icase {
        let letters = (from..=to.min(0x7F)).filter_map(other_case);
        ranges.extend(letters.map(|c| (c, c)));
    }
}
