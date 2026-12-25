//! What a headline should look like: `deserialize_deflist` and the options of
//! `prsd_headline`.

use crate::parser::Watch;
use crate::query::Failed;
use crate::refused::{PARAMETER, Refused, SYNTAX, refused};
use crate::steps::Steps;
use std::borrow::Cow;

/// How long a headline is and how it marks what was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub(super) most: i32,
    pub(super) least: i32,
    pub(super) short: i32,
    pub(super) fragments: i32,
    pub(super) whole: bool,
    pub(super) start: String,
    pub(super) stop: String,
    pub(super) delimiter: String,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            most: 35,
            least: 15,
            short: 3,
            fragments: 0,
            whole: false,
            start: "<b>".into(),
            stop: "</b>".into(),
            delimiter: " ... ".into(),
        }
    }
}

/// The longest that a mark may be.
const LONGEST: usize = i16::MAX as usize;

impl Options {
    /// Reads names and their values: `StartSel = "<", StopSel='>'`. That a
    /// name or a value is wrong is the inner error, as Postgres finds it only
    /// once there is a text. `int` reads a number, and `error` says why there
    /// are no options.
    pub fn read<W: Watch, E>(
        text: &str,
        int: impl Fn(&str) -> Result<i32, E>,
        error: impl Fn(Refused) -> E,
        watch: W,
    ) -> Result<Result<Self, E>, Failed<W::Stop>> {
        let mut options = Self::default();
        let mut wrong = None;
        each(text, &mut Steps::new(watch), |name, value| {
            if wrong.is_none() {
                wrong = options.set(name, value, &int, &error).err();
            }
        })?;
        Ok(match wrong {
            Some(wrong) => Err(wrong),
            None => options.check().map_err(error).map(|()| options),
        })
    }

    fn set<E>(
        &mut self,
        name: &str,
        value: &str,
        int: impl Fn(&str) -> Result<i32, E>,
        error: impl Fn(Refused) -> E,
    ) -> Result<(), E> {
        let is = |known: &str| name.eq_ignore_ascii_case(known);
        if is("MaxWords") {
            self.most = int(value)?;
        } else if is("MinWords") {
            self.least = int(value)?;
        } else if is("ShortWord") {
            self.short = int(value)?;
        } else if is("MaxFragments") {
            self.fragments = int(value)?;
        } else if is("StartSel") {
            value.clone_into(&mut self.start);
        } else if is("StopSel") {
            value.clone_into(&mut self.stop);
        } else if is("FragmentDelimiter") {
            value.clone_into(&mut self.delimiter);
        } else if is("HighlightAll") {
            self.whole = ["1", "on", "true", "t", "y", "yes"]
                .iter()
                .any(|yes| value.eq_ignore_ascii_case(yes));
        } else {
            let message = format!("unrecognized headline parameter: \"{name}\"");
            return Err(error(refused(PARAMETER, message)));
        }
        Ok(())
    }

    fn check(&self) -> Result<(), Refused> {
        // Those of a whole text count for nothing.
        let wrong = [
            (
                self.least >= self.most,
                "MinWords must be less than MaxWords",
            ),
            (self.least <= 0, "MinWords must be positive"),
            (self.short < 0, "ShortWord must be >= 0"),
            (self.fragments < 0, "MaxFragments must be >= 0"),
        ];
        if let Some((_, message)) = wrong.iter().find(|(wrong, _)| *wrong && !self.whole) {
            return Err(refused(PARAMETER, *message));
        }
        let marks = [
            (&self.start, "StartSel"),
            (&self.stop, "StopSel"),
            (&self.delimiter, "FragmentDelimiter"),
        ];
        match marks.iter().find(|(mark, _)| mark.len() > LONGEST) {
            Some((_, name)) => Err(refused(
                PARAMETER,
                format!("value for \"{name}\" is too long"),
            )),
            None => Ok(()),
        }
    }
}

/// The names and values of the list in `text`, one after another.
fn each<W: Watch>(
    text: &str,
    steps: &mut Steps<W>,
    mut put: impl FnMut(&str, &str),
) -> Result<(), Failed<W::Stop>> {
    enum State {
        BeforeName,
        Name,
        QuotedName,
        BeforeEquals,
        BeforeValue,
        Value,
        /// Until this quote.
        Quoted(char),
    }
    let is_space = |c: char| matches!(c, ' ' | '\t'..='\r');
    // A name, a value and the marks that are kept, or the list in an error.
    steps.hold(4 * text.len()).map_err(Failed::Stopped)?;
    let (mut name, mut value) = (String::new(), String::new());
    let mut state = State::BeforeName;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        steps.take(1).map_err(Failed::Stopped)?;
        // Of two that stand for one, the second is gone after this.
        let mut twice = || chars.next_if_eq(&c).is_some();
        match state {
            State::BeforeName if is_space(c) || c == ',' => {}
            State::BeforeName => {
                name.clear();
                value.clear();
                state = if c == '"' {
                    State::QuotedName
                } else {
                    name.push(c);
                    State::Name
                };
            }
            State::Name if is_space(c) => state = State::BeforeEquals,
            State::Name if c == '=' => state = State::BeforeValue,
            State::QuotedName if c == '"' && !twice() => state = State::BeforeEquals,
            State::Name | State::QuotedName => name.push(c),
            State::BeforeEquals if c == '=' => state = State::BeforeValue,
            State::BeforeEquals if is_space(c) => {}
            State::BeforeEquals => return Err(invalid(text).into()),
            State::BeforeValue => match c {
                '\'' | '"' => state = State::Quoted(c),
                'E' if chars.next_if_eq(&'\'').is_some() => state = State::Quoted('\''),
                c if is_space(c) => {}
                c => {
                    value.push(c);
                    state = State::Value;
                }
            },
            State::Quoted(quote) if c == quote && !twice() => {
                put(&name, &value);
                state = State::BeforeName;
            }
            State::Quoted(quote) => {
                if quote == '\'' && c == '\\' {
                    twice();
                }
                value.push(c);
            }
            State::Value if c == ',' || is_space(c) => {
                put(&name, &plain(&value));
                state = State::BeforeName;
            }
            State::Value => value.push(c),
        }
    }
    match state {
        State::BeforeName => {}
        State::Value => put(&name, &plain(&value)),
        _ => return Err(invalid(text).into()),
    }
    Ok(())
}

fn invalid(text: &str) -> Refused {
    refused(SYNTAX, format!("invalid parameter list format: \"{text}\""))
}

/// A value without quotes that is a number is written as numbers are.
fn plain(value: &str) -> Cow<'_, str> {
    match value.parse::<i32>() {
        Ok(number) => number.to_string().into(),
        Err(_) => value.into(),
    }
}
