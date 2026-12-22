//! The units of an interval (`deltatktbl` of Postgres's `datetime.c`),
//! which `extract` and `date_trunc` name too.

use super::dt_tables::cmp_token;

/// A unit of time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unit {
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
