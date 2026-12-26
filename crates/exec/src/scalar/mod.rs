//! Values one at a time: Postgres's input and output functions, `numeric`,
//! dates, and the row-at-a-time evaluator that is the kernels' twin.

pub mod array;
pub mod bits;
mod bits_find;
pub mod bits_made;
pub mod bytes;
pub(crate) mod cast;
pub mod datetime;
pub(crate) mod draw;
mod dt_decode;
mod dt_fields;
pub(crate) mod dt_make;
mod dt_out;
mod dt_parse;
pub(crate) mod dt_part;
mod dt_tables;
mod dt_time;
pub(crate) mod dt_trunc;
pub(crate) mod dt_units;
mod dt_zone;
pub mod eval;
mod fixed;
mod float;
pub(crate) mod fmt;
pub mod init;
pub mod interval;
mod interval_in;
mod interval_iso;
mod interval_out;
pub(crate) mod json;
pub(crate) mod jsonpath;
pub mod like;
pub mod mac;
pub mod money;
pub mod name;
pub mod net;
mod net_in;
mod net_out;
pub mod numeric;
mod numeric_as;
mod numeric_in;
pub(crate) mod numeric_log;
pub mod ops;
pub(crate) mod patterns;
pub(crate) mod prng;
pub mod ranked;
pub(crate) mod record;
pub mod regs;
pub mod search;
pub mod session;
pub mod text;
pub mod time;
pub mod timestamptz;
pub mod tz;
pub mod vector;
pub(crate) mod wide;

pub use bytes::ByteaOutput;
pub use cast::cast;
pub(crate) use dt_tables::zone_abbrevs;
pub(crate) use dt_zone::unix_seconds;
pub use interval_in::interval_in;
pub use interval_out::{IntervalStyle, format_interval};

/// How values are written as text, and dates read: the settings a
/// session may change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Style {
    /// `DateStyle`.
    pub date: datetime::DateStyle,
    /// `bytea_output`.
    pub bytea: ByteaOutput,
    /// `extra_float_digits`.
    pub float_digits: i8,
    /// `IntervalStyle`.
    pub interval: IntervalStyle,
    /// `TimeZone`.
    pub zone: tz::Zone,
    /// `default_text_search_config`.
    pub search: search::Configuration,
    /// What the objects of the catalog are called.
    pub names: regs::Named,
}

impl Style {
    /// Postgres's defaults.
    pub const DEFAULT: Style = Style {
        date: datetime::DateStyle {
            output: datetime::DateOutput::Iso,
            order: datetime::DateOrder::Mdy,
        },
        bytea: ByteaOutput::Hex,
        float_digits: 1,
        interval: IntervalStyle::Postgres,
        zone: tz::Zone::GMT,
        search: search::Configuration::Of(search::Language::English),
        names: regs::Named(None),
    };

    /// The session's clock at `now`, microseconds since 2000-01-01 UTC.
    pub(crate) fn clock(&self, now: Option<i64>) -> datetime::Clock<'_> {
        datetime::Clock {
            zone: &self.zone,
            now,
        }
    }
}

impl Default for Style {
    fn default() -> Style {
        Style::DEFAULT
    }
}

impl Default for &Style {
    fn default() -> Self {
        static DEFAULT: Style = Style::DEFAULT;
        &DEFAULT
    }
}

impl From<datetime::DateStyle> for Style {
    fn from(date: datetime::DateStyle) -> Style {
        Style {
            date,
            ..Style::default()
        }
    }
}
