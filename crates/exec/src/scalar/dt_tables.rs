//! The keyword tables of Postgres's date/time input (`datetime.c`):
//! `datetktbl`, the `Default` time zone abbreviation set
//! (`src/timezone/tznames/Default`, `timezone_abbreviations`'s default) and
//! the zone names `pg_tzset` finds (`src/timezone/data/tzdata.zi`).

use std::cmp::Ordering;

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
    ("dow", Kind::Units, 32),
    ("doy", Kind::Units, 33),
    ("dst", Kind::Dtzmod, 3600),
    ("epoch", Kind::Reserv, DTK_EPOCH),
    ("feb", Kind::Month, 2),
    ("february", Kind::Month, 2),
    ("fri", Kind::Dow, 5),
    ("friday", Kind::Dow, 5),
    ("h", Kind::Units, 20),
    ("infinity", Kind::Reserv, DTK_LATE),
    ("isodow", Kind::Units, 37),
    ("isoyear", Kind::Units, 36),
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

/// `Default`'s abbreviations, lowercase and sorted: `name tz|dtz|dyntz`.
const ABBREVS: &str = include_str!("dt_abbrevs.txt");
/// The zone names, lowercase and sorted, one a line.
const ZONES: &str = include_str!("dt_zones.txt");

/// `strncmp(key, token, TOKMAXLEN)`.
fn cmp_token(key: &[u8], token: &[u8]) -> Ordering {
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

/// `DecodeTimezoneAbbrev` over the `Default` set: `TZ`, `DTZ` or `DYNTZ`.
/// Binary search, as Postgres's `datebsearch`.
pub(super) fn abbrev(key: &[u8]) -> Option<Kind> {
    let line = search_lines(ABBREVS, |l| {
        let name = l.split_once(' ').map_or(l, |(n, _)| n);
        cmp_token(name.as_bytes(), key)
    })?;
    Some(match line.split_once(' ').map_or("", |(_, k)| k) {
        "tz" => Kind::Tz,
        "dtz" => Kind::Dtz,
        _ => Kind::Dyntz,
    })
}

/// Whether `pg_tzset` accepts the name (case ignored): a zone it loads,
/// or else a POSIX zone specification `tzparse` reads, such as `GMT+8`.
pub(super) fn zone(key: &[u8]) -> bool {
    let named = search_lines(ZONES, |z| {
        z.bytes().cmp(key.iter().map(u8::to_ascii_lowercase))
    })
    .is_some();
    named || (key.len() <= 255 && key.first() != Some(&b':') && posix_tz(key))
}

/// `getnum`: digits in `min..=max`, failing as soon as they pass `max`.
fn getnum(s: &[u8], at: &mut usize, min: u32, max: u32) -> Option<u32> {
    if !s.get(*at)?.is_ascii_digit() {
        return None;
    }
    let mut n = 0u32;
    while let Some(d) = s.get(*at).filter(|d| d.is_ascii_digit()) {
        n = n * 10 + u32::from(d - b'0');
        if n > max {
            return None;
        }
        *at += 1;
    }
    (n >= min).then_some(n)
}

/// `getoffset`: `[+-]hh[:mm[:ss]]`, hours up to 167.
fn getoffset(s: &[u8], at: &mut usize) -> Option<()> {
    if matches!(s.get(*at), Some(b'-' | b'+')) {
        *at += 1;
    }
    getnum(s, at, 0, 167)?;
    if s.get(*at) == Some(&b':') {
        *at += 1;
        getnum(s, at, 0, 59)?;
        if s.get(*at) == Some(&b':') {
            *at += 1;
            getnum(s, at, 0, 60)?;
        }
    }
    Some(())
}

/// `getzname` or `getqzname`: an abbreviation's length.
fn getname(s: &[u8], at: &mut usize) -> Option<usize> {
    if s.get(*at) == Some(&b'<') {
        *at += 1;
        let from = *at;
        while s.get(*at).is_some_and(|&c| c != b'>') {
            *at += 1;
        }
        s.get(*at)?;
        *at += 1;
        Some(*at - 1 - from)
    } else {
        let from = *at;
        while s
            .get(*at)
            .is_some_and(|&c| !c.is_ascii_digit() && !matches!(c, b',' | b'-' | b'+'))
        {
            *at += 1;
        }
        Some(*at - from)
    }
}

/// `getrule`: `Jn`, `n` or `Mm.w.d`, then `/time`.
fn getrule(s: &[u8], at: &mut usize) -> Option<()> {
    match s.get(*at).map(u8::to_ascii_uppercase) {
        Some(b'J') => {
            *at += 1;
            getnum(s, at, 1, 365)?;
        }
        Some(b'M') => {
            *at += 1;
            getnum(s, at, 1, 12)?;
            (s.get(*at) == Some(&b'.')).then_some(())?;
            *at += 1;
            getnum(s, at, 1, 5)?;
            (s.get(*at) == Some(&b'.')).then_some(())?;
            *at += 1;
            getnum(s, at, 0, 6)?;
        }
        Some(c) if c.is_ascii_digit() => {
            getnum(s, at, 0, 365)?;
        }
        _ => return None,
    }
    if s.get(*at) == Some(&b'/') {
        *at += 1;
        getoffset(s, at)?;
    }
    Some(())
}

/// `tzparse(name, sp, false)`: `std offset [dst [offset] [,rule,rule]]`.
fn posix_tz(s: &[u8]) -> bool {
    let parse = || -> Option<()> {
        let mut at = 0;
        getname(s, &mut at)?;
        s.get(at)?;
        getoffset(s, &mut at)?;
        if at == s.len() {
            return Some(());
        }
        if getname(s, &mut at)? == 0 {
            return None;
        }
        if !matches!(s.get(at), None | Some(b',' | b';')) {
            getoffset(s, &mut at)?;
        }
        if at == s.len() {
            // `TZDEFRULESTRING`, always valid.
            return Some(());
        }
        if !matches!(s[at], b',' | b';') {
            return None;
        }
        at += 1;
        getrule(s, &mut at)?;
        (s.get(at) == Some(&b',')).then_some(())?;
        at += 1;
        getrule(s, &mut at)?;
        (at == s.len()).then_some(())
    };
    parse().is_some()
}

#[cfg(test)]
mod tests {
    use super::zone;

    /// What Postgres 17.12 answers to `SET TIME ZONE '<spec>'` (`pg_tzset`),
    /// recorded live: date input splits a field at `,` so these rules never
    /// reach `tzparse` from a date literal.
    #[test]
    fn posix_zone_specs_follow_tzparse() {
        let ok = [
            "EST5EDT,M3.2.0,M11.1.0",
            "EST5EDT,M3.2.0/2,M11.1.0/2:30:00",
            "<+03>-3",
            "<+0330>-3:30<+0430>,J79/24,J263/24",
            "EST5EDT,60,300",
            "EST5EDT4,M3.2.0,M11.1.0",
            "<>3",
            "FOO5BAR",
            "FOO5:30:60",
            "FOO-5BAR-4",
            "FOO5BAR,J1/-2,J2/+3",
            "FOO5BAR,J1/24:59,J2",
            "FOO5BAR,0,365",
            "FO5",
            "FOO5<BAR>",
            "FOO5<BAR>4,M3.2.0,M11.1.0",
            "FOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOO5",
            "america/new_york",
            "America/New_York",
        ];
        let bad = [
            "EST5EDT,J60,J300,",
            "EST5EDT;M3.2.0,M11.1.0",
            "EST5EDT,M13.2.0,M11.1.0",
            "EST5EDT,M3.6.0,M11.1.0",
            "EST5EDT,M3.2.7,M11.1.0",
            "EST5EDT,J0,J300",
            "EST5EDT,366,300",
            "EST5EDT,X3,300",
            "EST5EDT,M3.2.0",
            "EST5EDT,M3.2,M11.1.0",
            "<+03",
            "FOO5:30:61",
            "FOO5BAR,J1/168,J2",
            "FOO5BAR,J1/169,J2",
            "FOO5BAR,M3.2.0/2",
            "FOO5BAR,M3.2.0,",
            "FOO",
            "FOO5<BAR",
            "FOO5BAR4:00:00:00",
        ];
        for z in ok {
            assert!(zone(z.as_bytes()), "{z} should be accepted");
        }
        for z in bad {
            assert!(!zone(z.as_bytes()), "{z} should be refused");
        }
    }
}
