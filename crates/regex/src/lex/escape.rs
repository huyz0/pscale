//! What follows a backslash (`lexescape`).

use super::{Lexed, Lexer, Token};
use crate::Error;
use crate::chars::{MAX, Named};

impl Lexer<'_> {
    /// What a backslash, which is stepped over, makes of what follows.
    pub(super) fn escape(&mut self) -> Lexed<Token> {
        let c = self.take().unwrap_or_default();
        let ch = char::from_u32(c).filter(char::is_ascii_alphanumeric);
        let Some(ch) = ch else {
            return Ok(Token::Plain(c));
        };
        let plain = |c: u32| Ok(Token::Plain(c));
        let in_range = |c: u32| {
            if c <= MAX {
                plain(c)
            } else {
                Err(Error::Escape)
            }
        };
        match ch {
            'a' => plain(0x07),
            'A' => Ok(Token::TextStart),
            'b' => plain(0x08),
            'B' => plain('\\'.into()),
            'c' => match self.take() {
                Some(c) => plain(c & 0x1F),
                None => Err(Error::Escape),
            },
            'd' => Ok(Token::In(Named::Digit)),
            'D' => Ok(Token::NotIn(Named::Digit)),
            'e' => plain(0x1B),
            'f' => plain(0x0C),
            'm' => Ok(Token::WordStart),
            'M' => Ok(Token::WordEnd),
            'n' => plain(0x0A),
            'r' => plain(0x0D),
            's' => Ok(Token::In(Named::Space)),
            'S' => Ok(Token::NotIn(Named::Space)),
            't' => plain(0x09),
            'u' => in_range(self.digits(16, 4, 4)?),
            'U' => in_range(self.digits(16, 8, 8)?),
            'v' => plain(0x0B),
            'w' => Ok(Token::In(Named::Word)),
            'W' => Ok(Token::NotIn(Named::Word)),
            'x' => in_range(self.digits(16, 1, 255)?),
            'y' => Ok(Token::WordEdge),
            'Y' => Ok(Token::NotWordEdge),
            'Z' => Ok(Token::TextEnd),
            '0'..='9' => {
                let after = self.at;
                self.at -= 1;
                if ch != '0' {
                    let n = self.digits(10, 1, 255)?;
                    // One digit is a back reference, and more are if there
                    // are so many groups.
                    if self.at == after || (n as i32 > 0 && n as usize <= self.groups) {
                        return Ok(Token::Backref(n));
                    }
                    self.at = after - 1;
                }
                let n = self.digits(8, 1, 3)?;
                if n > 0xFF {
                    self.at -= 1;
                    return plain(n >> 3);
                }
                plain(n)
            }
            _ => Err(Error::Escape),
        }
    }

    /// The number that the next digits write; it wraps around.
    fn digits(&mut self, base: u32, fewest: usize, most: usize) -> Lexed<u32> {
        let (mut n, mut len) = (0u32, 0);
        while len < most
            && let Some(d) = self.peek(0).and_then(|c| c.to_digit(base))
        {
            self.at += 1;
            len += 1;
            n = n.wrapping_mul(base).wrapping_add(d);
        }
        if len < fewest {
            return Err(Error::Escape);
        }
        Ok(n)
    }
}
