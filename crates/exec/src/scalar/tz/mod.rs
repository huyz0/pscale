//! Time zones: the IANA data of the release Postgres 17.12 was built with,
//! compiled in (`scripts/pack-tz.py`), and POSIX zone strings; the lookups
//! of Postgres's `pgtz.c` and `localtime.c`.

mod posix;
mod state;
#[cfg(test)]
mod tests;
mod tzif;

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use state::{Kind, State};

/// The packed zones: a line, a directory, then the zones' data.
static PACKED: &[u8] = include_bytes!("zones.bin");
/// The most zones of POSIX strings kept beside those in use.
const MOST_STRINGS: usize = 256;
/// `TZ_STRLEN_MAX`.
const LONGEST: usize = 255;

/// A time zone.
#[derive(Clone)]
pub struct Zone(Held);

/// Where a zone's history is: the named ones stay for the life of the
/// process, those of POSIX strings for as long as a zone holds them.
#[derive(Clone)]
enum Held {
    Named(&'static State),
    Posix(Arc<State>),
}

/// How clocks stood at some time in a zone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local<'a> {
    /// Seconds east of UTC.
    pub offset: i32,
    /// Whether it is daylight time.
    pub dst: bool,
    /// The abbreviation, such as `CEST`.
    pub abbreviation: &'a str,
}

static GMT: State = State {
    name: Cow::Borrowed("GMT"),
    ats: Vec::new(),
    types: Vec::new(),
    kinds: Cow::Borrowed(&[Kind {
        offset: 0,
        dst: false,
        name: 0,
    }]),
    chars: Cow::Borrowed(b"GMT\0"),
    goback: false,
    goahead: false,
    first: 0,
    index: Vec::new(),
    base: 0,
};

/// A named zone, read when first used.
struct Named {
    name: &'static str,
    data: &'static [u8],
    state: OnceLock<Option<State>>,
}

/// Every named zone, in the order of its lowercase name.
fn named() -> &'static [Named] {
    static ALL: OnceLock<Vec<Named>> = OnceLock::new();
    ALL.get_or_init(|| directory(PACKED).unwrap_or_default())
}

/// The release and count of the first line, the directory's entries.
fn directory(packed: &'static [u8]) -> Option<Vec<Named>> {
    let end = packed.iter().position(|&c| c == b'\n')?;
    let line = std::str::from_utf8(&packed[..end]).ok()?;
    let count: usize = line.rsplit(' ').next()?.parse().ok()?;
    let mut entries = Vec::with_capacity(count);
    let mut at = &packed[end + 1..];
    for _ in 0..count {
        let (len, rest) = at.split_first()?;
        let (name, rest) = rest.split_at_checked(usize::from(*len))?;
        let (place, rest) = rest.split_first_chunk::<6>()?;
        let [a, b, c, d, e, f] = *place;
        let offset = u32::from_be_bytes([a, b, c, d]) as usize;
        entries.push((name, offset, usize::from(u16::from_be_bytes([e, f]))));
        at = rest;
    }
    let zone = |(name, offset, len)| {
        Some(Named {
            name: std::str::from_utf8(name).ok()?,
            data: at.get(offset..offset + len)?,
            state: OnceLock::new(),
        })
    };
    entries.into_iter().map(zone).collect()
}

/// A lowercase name against another in any case.
fn compare(name: &str, key: &[u8]) -> Ordering {
    let lower = |b: &u8| b.to_ascii_lowercase();
    name.bytes().map(|b| lower(&b)).cmp(key.iter().map(lower))
}

impl Zone {
    /// `GMT`, the default.
    pub const GMT: Zone = Zone(Held::Named(&GMT));

    /// `pg_tzset`: the zone of a name in any case, or of a POSIX string.
    pub fn named(name: &[u8]) -> Option<Zone> {
        if name.len() > LONGEST {
            return None;
        }
        if name.eq_ignore_ascii_case(b"GMT") {
            return Some(Zone::GMT);
        }
        let all = named();
        if let Ok(i) = all.binary_search_by(|z| compare(z.name, name)) {
            let state = all[i].state.get_or_init(|| {
                let mut state = tzif::read(all[i].data)?;
                state.name = Cow::Borrowed(all[i].name);
                Some(state)
            });
            return state.as_ref().map(|s| Zone(Held::Named(s)));
        }
        Zone::posix(name)
    }

    #[inline]
    fn state(&self) -> &State {
        match &self.0 {
            Held::Named(state) => state,
            Held::Posix(state) => state,
        }
    }

    /// A zone by a POSIX string. The last ones read are kept to be shared,
    /// a full table is begun anew: strings come from rows, so neither
    /// their number nor their use says that a session needs them.
    fn posix(name: &[u8]) -> Option<Zone> {
        static SEEN: Mutex<BTreeMap<String, Arc<State>>> = Mutex::new(BTreeMap::new());
        let upper = std::str::from_utf8(name).ok()?.to_ascii_uppercase();
        if upper.starts_with(':') {
            return None;
        }
        let seen = || SEEN.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(state) = seen().get(&upper) {
            return Some(Zone(Held::Posix(Arc::clone(state))));
        }
        let mut state = posix::parse(upper.as_bytes())?;
        state.name = Cow::Owned(upper.clone());
        let state = Arc::new(state);
        let mut seen = seen();
        if seen.len() >= MOST_STRINGS {
            seen.clear();
        }
        seen.insert(upper, Arc::clone(&state));
        Some(Zone(Held::Posix(state)))
    }

    /// `pg_tzset_offset`: the zone `west` seconds behind UTC.
    pub fn fixed(west: i32) -> Option<Zone> {
        let (abs, sign) = (west.unsigned_abs(), if west > 0 { '-' } else { '+' });
        let mut text = format!("{:02}", abs / 3600);
        if abs % 3600 != 0 {
            text.push_str(&format!(":{:02}", abs / 60 % 60));
            if abs % 60 != 0 {
                text.push_str(&format!(":{:02}", abs % 60));
            }
        }
        let other = if west > 0 { '+' } else { '-' };
        Zone::posix(format!("<{sign}{text}>{other}{text}").as_bytes())
    }

    /// Every named zone's name.
    pub fn names() -> impl Iterator<Item = &'static str> {
        named().iter().map(|z| z.name)
    }

    /// Its name, as `SHOW TimeZone` gives it.
    pub fn name(&self) -> &str {
        &self.state().name
    }

    /// `pg_get_timezone_offset`: seconds east of UTC, if that never
    /// changed.
    pub(crate) fn constant(&self) -> Option<i32> {
        let (first, rest) = self.state().kinds.split_first()?;
        let same = rest.iter().all(|k| k.offset == first.offset);
        same.then_some(first.offset)
    }

    /// How clocks stand at `t`, seconds since 1970.
    #[inline]
    pub fn at(&self, t: i64) -> Local<'_> {
        self.local(self.state().at(t))
    }

    /// Seconds east of UTC at `t`, seconds since 1970.
    #[inline]
    pub fn offset_at(&self, t: i64) -> i32 {
        self.state().at(t).offset
    }

    /// `DetermineTimeZoneOffset`: how clocks stood when they showed
    /// `local`, seconds since 1970 as if they ran on UTC.
    #[inline]
    pub fn of_local(&self, local: i64) -> Local<'_> {
        self.local(self.state().of_local(local))
    }

    /// `DetermineTimeZoneAbbrevOffsetInternal`: what an abbreviation in
    /// any case stood for in this zone at `t`.
    pub(crate) fn abbreviated(&self, name: &[u8], t: i64) -> Option<Local<'_>> {
        let kind = self.state().named(&name.to_ascii_uppercase(), t)?;
        Some(self.local(kind))
    }

    fn local(&self, kind: Kind) -> Local<'_> {
        Local {
            offset: kind.offset,
            dst: kind.dst,
            abbreviation: self.state().abbreviation(kind),
        }
    }
}

impl fmt::Debug for Zone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Zone({})", self.name())
    }
}

impl PartialEq for Zone {
    fn eq(&self, o: &Zone) -> bool {
        std::ptr::eq(self.state(), o.state()) || self.name() == o.name()
    }
}

impl Eq for Zone {}
