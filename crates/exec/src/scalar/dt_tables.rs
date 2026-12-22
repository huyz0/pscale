//! The keyword tables of Postgres's date/time input (`datetime.c`):
//! `datetktbl` and the `Default` set of time zone
//! abbreviations (`timezone_abbreviations`'s default).

use std::cmp::Ordering;

use super::tz::Zone;

/// `TOKMAXLEN`: tokens compare on their first ten bytes (`strncmp`).
const TOKMAXLEN: usize = 10;

/// A token's field type (`datetime.h`); its value is the bit `DTK_M` sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Reserv = 0,
    Month = 1,
    Year = 2,
    Day = 3,
    Tz = 5,
    Dtz = 6,
    Dyntz = 7,
    IgnoreDtf = 8,
    Ampm = 9,
    Doy = 15,
    Dow = 16,
    Units = 17,
    Adbc = 18,
    Isotime = 23,
    Dtzmod = 28,
}

impl Kind {
    /// `DTK_M(type)`.
    pub(super) fn bit(self) -> u32 {
        1 << (self as u32)
    }
}

/// `DTK_DATE_M`.
pub(super) const DATE_M: u32 = (1 << 2) | (1 << 1) | (1 << 3);
/// `DTK_TIME_M`: hour (10), minute (11) and every seconds field (12-14).
pub(super) const TIME_M: u32 = (1 << 10) | (1 << 11) | (1 << 12) | (1 << 13) | (1 << 14);

/// `RESERV` values.
pub(super) const DTK_EARLY: i32 = 9;
pub(super) const DTK_LATE: i32 = 10;
pub(super) const DTK_EPOCH: i32 = 11;
pub(super) const DTK_NOW: i32 = 12;
pub(super) const DTK_YESTERDAY: i32 = 13;
pub(super) const DTK_TODAY: i32 = 14;
pub(super) const DTK_TOMORROW: i32 = 15;
pub(super) const DTK_ZULU: i32 = 16;
/// `DTK_TIME`: the value of the `t` filler.
pub(super) const DTK_TIME: i32 = 3;
/// `DTK_JULIAN`: the value of `j`, `jd` and `julian`.
pub(super) const DTK_JULIAN: i32 = 31;
/// `DTK_DOW` and the like: fields of a date that no unit is.
pub(super) const DTK_DOW: i32 = 32;
pub(super) const DTK_DOY: i32 = 33;
pub(super) const DTK_ISOYEAR: i32 = 36;
pub(super) const DTK_ISODOW: i32 = 37;
/// `AM`, `PM`, `HR24` for `AMPM`; `AD`, `BC` for `ADBC`.
pub(super) const AM: i32 = 0;
pub(super) const PM: i32 = 1;
pub(super) const HR24: i32 = 2;
pub(super) const BC: i32 = 1;

/// `datetktbl`, sorted as `datebsearch` needs.
const DATETKTBL: &[(&str, Kind, i32)] = &[
    ("+infinity", Kind::Reserv, DTK_LATE),
    ("-infinity", Kind::Reserv, DTK_EARLY),
    ("ad", Kind::Adbc, 0),
    ("allballs", Kind::Reserv, DTK_ZULU),
    ("am", Kind::Ampm, AM),
    ("apr", Kind::Month, 4),
    ("april", Kind::Month, 4),
    ("at", Kind::IgnoreDtf, 0),
    ("aug", Kind::Month, 8),
    ("august", Kind::Month, 8),
    ("bc", Kind::Adbc, BC),
    ("d", Kind::Units, 21),
    ("dec", Kind::Month, 12),
    ("december", Kind::Month, 12),
    ("dow", Kind::Units, DTK_DOW),
    ("doy", Kind::Units, DTK_DOY),
    ("dst", Kind::Dtzmod, 3600),
    ("epoch", Kind::Reserv, DTK_EPOCH),
    ("feb", Kind::Month, 2),
    ("february", Kind::Month, 2),
    ("fri", Kind::Dow, 5),
    ("friday", Kind::Dow, 5),
    ("h", Kind::Units, 20),
    ("infinity", Kind::Reserv, DTK_LATE),
    ("isodow", Kind::Units, DTK_ISODOW),
    ("isoyear", Kind::Units, DTK_ISOYEAR),
    ("j", Kind::Units, DTK_JULIAN),
    ("jan", Kind::Month, 1),
    ("january", Kind::Month, 1),
    ("jd", Kind::Units, DTK_JULIAN),
    ("jul", Kind::Month, 7),
    ("julian", Kind::Units, DTK_JULIAN),
    ("july", Kind::Month, 7),
    ("jun", Kind::Month, 6),
    ("june", Kind::Month, 6),
    ("m", Kind::Units, 23),
    ("mar", Kind::Month, 3),
    ("march", Kind::Month, 3),
    ("may", Kind::Month, 5),
    ("mm", Kind::Units, 19),
    ("mon", Kind::Dow, 1),
    ("monday", Kind::Dow, 1),
    ("nov", Kind::Month, 11),
    ("november", Kind::Month, 11),
    ("now", Kind::Reserv, DTK_NOW),
    ("oct", Kind::Month, 10),
    ("october", Kind::Month, 10),
    ("on", Kind::IgnoreDtf, 0),
    ("pm", Kind::Ampm, PM),
    ("s", Kind::Units, 18),
    ("sat", Kind::Dow, 6),
    ("saturday", Kind::Dow, 6),
    ("sep", Kind::Month, 9),
    ("sept", Kind::Month, 9),
    ("september", Kind::Month, 9),
    ("sun", Kind::Dow, 0),
    ("sunday", Kind::Dow, 0),
    ("t", Kind::Isotime, DTK_TIME),
    ("thu", Kind::Dow, 4),
    ("thur", Kind::Dow, 4),
    ("thurs", Kind::Dow, 4),
    ("thursday", Kind::Dow, 4),
    ("today", Kind::Reserv, DTK_TODAY),
    ("tomorrow", Kind::Reserv, DTK_TOMORROW),
    ("tue", Kind::Dow, 2),
    ("tues", Kind::Dow, 2),
    ("tuesday", Kind::Dow, 2),
    ("wed", Kind::Dow, 3),
    ("wednesday", Kind::Dow, 3),
    ("weds", Kind::Dow, 3),
    ("y", Kind::Units, 25),
    ("yesterday", Kind::Reserv, DTK_YESTERDAY),
];

/// `Default`'s abbreviations, lowercase and sorted: the name, `tz`, `dtz`
/// or `dyntz`, and the seconds east of UTC or the zone that has it.
const ABBREVS: &str = include_str!("tz/abbrevs.txt");

/// `strncmp(key, token, TOKMAXLEN)`.
pub(super) fn cmp_token(key: &[u8], token: &[u8]) -> Ordering {
    key[..key.len().min(TOKMAXLEN)].cmp(&token[..token.len().min(TOKMAXLEN)])
}

/// `DecodeSpecial`: the keyword's type and value, `None` for
/// `UNKNOWN_FIELD`. `key` is lowercase.
pub(super) fn special(key: &[u8]) -> Option<(Kind, i32)> {
    DATETKTBL
        .binary_search_by(|(t, _, _)| cmp_token(key, t.as_bytes()).reverse())
        .ok()
        .map(|i| (DATETKTBL[i].1, DATETKTBL[i].2))
}

/// Binary search over sorted lines without building an index: `ord`
/// compares a line with the key. Returns the matching line.
fn search_lines(text: &str, ord: impl Fn(&str) -> Ordering) -> Option<&str> {
    let b = text.as_bytes();
    let (mut lo, mut hi) = (0, b.len());
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let start = b[lo..mid]
            .iter()
            .rposition(|&c| c == b'\n')
            .map_or(lo, |i| lo + i + 1);
        let end = b[start..]
            .iter()
            .position(|&c| c == b'\n')
            .map_or(b.len(), |i| start + i);
        let line = &text[start..end];
        match ord(line) {
            Ordering::Equal => return Some(line),
            Ordering::Less => lo = end + 1,
            Ordering::Greater => hi = start,
        }
    }
    None
}

/// What a time zone abbreviation stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Abbrev {
    /// `TZ`: standard time, so many seconds east of UTC.
    Standard(i32),
    /// `DTZ`: daylight time, likewise.
    Daylight(i32),
    /// `DYNTZ`: what this zone means by it at the time.
    Dynamic(Zone),
}

/// `DecodeTimezoneAbbrev` over the `Default` set, by the binary search of
/// Postgres's `datebsearch`. `key` is lowercase.
pub(super) fn abbrev(key: &[u8]) -> Option<Abbrev> {
    let line = search_lines(ABBREVS, |l| {
        let name = l.split_once(' ').map_or(l, |(n, _)| n);
        cmp_token(name.as_bytes(), key)
    })?;
    let mut words = line.split(' ').skip(1);
    let (kind, value) = (words.next()?, words.next()?);
    Some(match kind {
        "tz" => Abbrev::Standard(value.parse().ok()?),
        "dtz" => Abbrev::Daylight(value.parse().ok()?),
        _ => Abbrev::Dynamic(Zone::named(value.as_bytes())?),
    })
}

/// Every abbreviation of the `Default` set in capitals, with its seconds east
/// of UTC and whether it is daylight time, at `now` for one whose meaning
/// changed: seconds since 1970.
pub(crate) fn zone_abbrevs(now: i64) -> impl Iterator<Item = (String, i32, bool)> {
    ABBREVS.lines().filter_map(move |line| {
        let name = line.split(' ').next()?;
        let (east, dst) = match abbrev(name.as_bytes())? {
            Abbrev::Standard(east) => (east, false),
            Abbrev::Daylight(east) => (east, true),
            Abbrev::Dynamic(zone) => {
                let then = zone.abbreviated(name.as_bytes(), now);
                let then = then.unwrap_or_else(|| zone.at(now));
                (then.offset, then.dst)
            }
        };
        Some((name.to_ascii_uppercase(), east, dst))
    })
}
