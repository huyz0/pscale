//! `interval` and `time with time zone` values.

use std::fmt;

/// An `interval`: Postgres keeps months, days and microseconds apart.
/// Its `==` tells `1 mon` from `30 days`, which SQL holds equal: they have
/// one [`Interval::span`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Interval {
    /// Months.
    pub months: i32,
    /// Days.
    pub days: i32,
    /// Microseconds.
    pub micros: i64,
}

impl Interval {
    /// `INTERVAL_NOEND`: `infinity`.
    pub const INFINITY: Interval = Interval {
        months: i32::MAX,
        days: i32::MAX,
        micros: i64::MAX,
    };
    /// `INTERVAL_NOBEGIN`: `-infinity`.
    pub const NEG_INFINITY: Interval = Interval {
        months: i32::MIN,
        days: i32::MIN,
        micros: i64::MIN,
    };

    /// An interval equal to those of this [`Interval::span`].
    pub fn of_span(span: i128) -> Interval {
        const DAY: i128 = 86_400_000_000;
        let within = |v: i128, least: i32, most: i32| v.clamp(least.into(), most.into()) as i32;
        let months = within(span / (30 * DAY), i32::MIN, i32::MAX);
        let rest = span - i128::from(months) * 30 * DAY;
        let days = within(rest / DAY, i32::MIN, i32::MAX);
        Interval {
            months,
            days,
            micros: (rest - i128::from(days) * DAY) as i64,
        }
    }

    /// Whether it is neither infinity.
    #[inline]
    pub fn is_finite(self) -> bool {
        self != Interval::INFINITY && self != Interval::NEG_INFINITY
    }

    /// `interval_cmp_value`: its length in microseconds, a month being 30
    /// days and a day 24 hours, by which intervals compare and group.
    #[inline]
    pub fn span(self) -> i128 {
        let days = i64::from(self.months) * 30 + i64::from(self.days);
        i128::from(days) * 86_400_000_000 + i128::from(self.micros)
    }
}

/// A `time with time zone`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct TimeTz {
    /// Microseconds since midnight on the zone's clocks.
    pub micros: i64,
    /// Seconds west of UTC.
    pub zone: i32,
}

impl TimeTz {
    /// The value as a number that orders as `timetz_cmp` does: by the time
    /// in UTC, then by zone. Columns hold it so.
    #[inline]
    pub fn key(self) -> u128 {
        let utc = self.micros.wrapping_add(i64::from(self.zone) * 1_000_000);
        let utc = (utc as u64) ^ (1 << 63);
        let zone = (self.zone as u32) ^ (1 << 31);
        u128::from(utc) << 32 | u128::from(zone)
    }

    /// The value of a [`TimeTz::key`].
    #[inline]
    pub fn from_key(key: u128) -> TimeTz {
        let zone = (key as u32 ^ (1 << 31)) as i32;
        let utc = ((key >> 32) as u64 ^ (1 << 63)) as i64;
        TimeTz {
            micros: utc.wrapping_sub(i64::from(zone) * 1_000_000),
            zone,
        }
    }
}

/// `intervaltypmodout`: the fields and precision a typmod declares, as they
/// follow the type's name.
pub(super) struct Fields(pub i32);

impl fmt::Display for Fields {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 < 0 {
            return Ok(());
        }
        let fields = (self.0 >> 16) & 0x7FFF;
        if fields != 0x7FFF {
            const NAMES: [(u32, &str); 6] = [
                (2, "year"),
                (1, "month"),
                (3, "day"),
                (10, "hour"),
                (11, "minute"),
                (12, "second"),
            ];
            let mut named = NAMES.iter().filter(|(bit, _)| fields >> bit & 1 == 1);
            if let Some((_, first)) = named.next() {
                write!(f, " {first}")?;
            }
            if let Some((_, last)) = named.next_back() {
                write!(f, " to {last}")?;
            }
        }
        match self.0 & 0xFFFF {
            0xFFFF => Ok(()),
            precision => write!(f, "({precision})"),
        }
    }
}
