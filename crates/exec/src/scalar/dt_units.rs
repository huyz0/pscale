//! The units of an interval (`deltatktbl` of Postgres's `datetime.c`),
//! which `extract` and `date_trunc` name too.

use super::dt_tables::{self, Kind, cmp_token};
use crate::error::{ExecError, SqlState};

/// A unit of time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unit {
    Microsecond,
    Millisecond,
    Second,
    Minute,
    Hour,
    Day,
    Week,
    Month,
    Quarter,
    Year,
    Decade,
    Century,
    Millennium,
    Zone,
    ZoneHour,
    ZoneMinute,
    // What only `extract` names.
    Julian,
    /// The day of the week from Sunday, 0.
    Dow,
    /// The same from Monday, 1.
    IsoDow,
    /// The day of the year.
    Doy,
    IsoYear,
    Epoch,
}

/// A word of an interval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Word {
    /// `@`, which says nothing.
    Filler,
    Ago,
    Unit(Unit),
}

/// `deltatktbl`, sorted, each word cut to ten bytes.
const WORDS: &[(&str, Word)] = &[
    ("@", Word::Filler),
    ("ago", Word::Ago),
    ("c", Word::Unit(Unit::Century)),
    ("cent", Word::Unit(Unit::Century)),
    ("centuries", Word::Unit(Unit::Century)),
    ("century", Word::Unit(Unit::Century)),
    ("d", Word::Unit(Unit::Day)),
    ("day", Word::Unit(Unit::Day)),
    ("days", Word::Unit(Unit::Day)),
    ("dec", Word::Unit(Unit::Decade)),
    ("decade", Word::Unit(Unit::Decade)),
    ("decades", Word::Unit(Unit::Decade)),
    ("decs", Word::Unit(Unit::Decade)),
    ("h", Word::Unit(Unit::Hour)),
    ("hour", Word::Unit(Unit::Hour)),
    ("hours", Word::Unit(Unit::Hour)),
    ("hr", Word::Unit(Unit::Hour)),
    ("hrs", Word::Unit(Unit::Hour)),
    ("m", Word::Unit(Unit::Minute)),
    ("microsecon", Word::Unit(Unit::Microsecond)),
    ("mil", Word::Unit(Unit::Millennium)),
    ("millennia", Word::Unit(Unit::Millennium)),
    ("millennium", Word::Unit(Unit::Millennium)),
    ("millisecon", Word::Unit(Unit::Millisecond)),
    ("mils", Word::Unit(Unit::Millennium)),
    ("min", Word::Unit(Unit::Minute)),
    ("mins", Word::Unit(Unit::Minute)),
    ("minute", Word::Unit(Unit::Minute)),
    ("minutes", Word::Unit(Unit::Minute)),
    ("mon", Word::Unit(Unit::Month)),
    ("mons", Word::Unit(Unit::Month)),
    ("month", Word::Unit(Unit::Month)),
    ("months", Word::Unit(Unit::Month)),
    ("ms", Word::Unit(Unit::Millisecond)),
    ("msec", Word::Unit(Unit::Millisecond)),
    ("msecond", Word::Unit(Unit::Millisecond)),
    ("mseconds", Word::Unit(Unit::Millisecond)),
    ("msecs", Word::Unit(Unit::Millisecond)),
    ("qtr", Word::Unit(Unit::Quarter)),
    ("quarter", Word::Unit(Unit::Quarter)),
    ("s", Word::Unit(Unit::Second)),
    ("sec", Word::Unit(Unit::Second)),
    ("second", Word::Unit(Unit::Second)),
    ("seconds", Word::Unit(Unit::Second)),
    ("secs", Word::Unit(Unit::Second)),
    ("timezone", Word::Unit(Unit::Zone)),
    ("timezone_h", Word::Unit(Unit::ZoneHour)),
    ("timezone_m", Word::Unit(Unit::ZoneMinute)),
    ("us", Word::Unit(Unit::Microsecond)),
    ("usec", Word::Unit(Unit::Microsecond)),
    ("usecond", Word::Unit(Unit::Microsecond)),
    ("useconds", Word::Unit(Unit::Microsecond)),
    ("usecs", Word::Unit(Unit::Microsecond)),
    ("w", Word::Unit(Unit::Week)),
    ("week", Word::Unit(Unit::Week)),
    ("weeks", Word::Unit(Unit::Week)),
    ("y", Word::Unit(Unit::Year)),
    ("year", Word::Unit(Unit::Year)),
    ("years", Word::Unit(Unit::Year)),
    ("yr", Word::Unit(Unit::Year)),
    ("yrs", Word::Unit(Unit::Year)),
];

/// `DecodeUnits`; `key` is lowercase.
pub(super) fn word(key: &[u8]) -> Option<Word> {
    WORDS
        .binary_search_by(|(w, _)| cmp_token(w.as_bytes(), key))
        .ok()
        .map(|i| WORDS[i].1)
}

/// The unit an argument of `extract` or `date_trunc` names.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Named<'a> {
    text: &'a [u8],
    unit: Result<Unit, SqlState>,
}

/// The longest identifier (`NAMEDATALEN` less one).
const LONGEST: usize = 63;

impl<'a> Named<'a> {
    /// `date_trunc`'s: a unit of an interval.
    pub(crate) fn interval(text: &'a [u8]) -> Named<'a> {
        Named::read(text, |_| Err(SqlState::InvalidParameterValue))
    }

    /// `extract`'s, which may be a field of a date too.
    pub(crate) fn field(text: &'a [u8]) -> Named<'a> {
        Named::read(text, |key| {
            use dt_tables as t;
            Ok(match t::special(key) {
                Some((Kind::Units, t::DTK_JULIAN)) => Unit::Julian,
                Some((Kind::Units, t::DTK_DOW)) => Unit::Dow,
                Some((Kind::Units, t::DTK_DOY)) => Unit::Doy,
                Some((Kind::Units, t::DTK_ISODOW)) => Unit::IsoDow,
                Some((Kind::Units, t::DTK_ISOYEAR)) => Unit::IsoYear,
                // `mm`: the others are units of an interval as well.
                Some((Kind::Units, _)) => Unit::Minute,
                Some((Kind::Reserv, t::DTK_EPOCH)) => Unit::Epoch,
                Some((Kind::Reserv, _)) => return Err(SqlState::FeatureNotSupported),
                _ => return Err(SqlState::InvalidParameterValue),
            })
        })
    }

    fn read(text: &'a [u8], other: impl FnOnce(&[u8]) -> Result<Unit, SqlState>) -> Named<'a> {
        let mut low = [0; LONGEST];
        let key = &mut low[..text.len().min(LONGEST)];
        key.copy_from_slice(&text[..key.len()]);
        key.make_ascii_lowercase();
        let unit = match word(key) {
            Some(Word::Unit(unit)) => Ok(unit),
            Some(_) => Err(SqlState::InvalidParameterValue),
            None => other(key),
        };
        Named { text, unit }
    }

    /// The unit, if there is one of this name.
    pub(super) fn unit(self, ty: &str) -> crate::error::Result<Unit> {
        self.unit.map_err(|state| self.refused(state, ty))
    }

    /// [`Named::unit`] where a word such as `now` is not even known.
    pub(super) fn known(self, ty: &str) -> crate::error::Result<Unit> {
        self.unit
            .map_err(|_| self.refused(SqlState::InvalidParameterValue, ty))
    }

    /// The error of a unit that this type does not have.
    pub(super) fn unsupported(self, ty: &str) -> ExecError {
        self.refused(SqlState::FeatureNotSupported, ty)
    }

    #[cold]
    fn refused(self, state: SqlState, ty: &str) -> ExecError {
        let mut n = self.text.len().min(LONGEST);
        // Cut between characters.
        while n < self.text.len() && self.text[n] & 0xC0 == 0x80 {
            n -= 1;
        }
        let name = String::from_utf8_lossy(&self.text[..n]).to_ascii_lowercase();
        let what = match state {
            SqlState::FeatureNotSupported => "supported",
            _ => "recognized",
        };
        ExecError::new(state, format!("unit \"{name}\" not {what} for type {ty}"))
    }
}
