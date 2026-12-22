//! Values one at a time: Postgres's input and output functions, `numeric`,
//! dates, and the row-at-a-time evaluator that is the kernels' twin.

pub mod bytes;
mod cast;
pub mod datetime;
mod dt_decode;
mod dt_fields;
mod dt_parse;
mod dt_tables;
pub mod eval;
mod float;
pub mod init;
pub mod like;
pub mod numeric;
mod numeric_in;
pub mod ops;
pub mod text;
pub(crate) mod wide;

pub use bytes::ByteaOutput;

/// How values are written as text, and dates read: the settings a
/// session may change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    /// `DateStyle`.
    pub date: datetime::DateStyle,
    /// `bytea_output`.
    pub bytea: ByteaOutput,
    /// `extra_float_digits`.
    pub float_digits: i8,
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
    };
}

impl Default for Style {
    fn default() -> Style {
        Style::DEFAULT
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
